use super::{
    IdentityState, MatchTier, Origin, VoiceProfile, eligible,
    matcher::{CallGate, CallModels},
    name_key,
};
use crate::model::AttributionSource;
use serde::Serialize;
use std::collections::BTreeSet;
use uuid::Uuid;

pub fn profiles_without_meeting(profiles: &[VoiceProfile], held: Uuid) -> Vec<VoiceProfile> {
    profiles
        .iter()
        .filter_map(|p| {
            let mut p = p.clone();
            p.contributions.retain(|c| c.meeting_id != held);
            (!p.contributions.is_empty()).then_some(p)
        })
        .collect()
}

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GateCounts {
    pub no_samples: usize,
    pub too_few_for_suggestion: usize,
    pub inconsistent_query: usize,
    pub no_models: usize,
    pub below_suggestion_score: usize,
    pub too_few_for_automatic: usize,
    pub below_automatic_duration: usize,
    pub below_automatic_score: usize,
    pub below_automatic_margin: usize,
    pub automatic: usize,
}

impl GateCounts {
    fn record(&mut self, gate: CallGate) {
        *match gate {
            CallGate::NoSamples => &mut self.no_samples,
            CallGate::TooFewForSuggestion => &mut self.too_few_for_suggestion,
            CallGate::InconsistentQuery => &mut self.inconsistent_query,
            CallGate::NoModels => &mut self.no_models,
            CallGate::BelowSuggestionScore => &mut self.below_suggestion_score,
            CallGate::TooFewForAutomatic => &mut self.too_few_for_automatic,
            CallGate::BelowAutomaticDuration => &mut self.below_automatic_duration,
            CallGate::BelowAutomaticScore => &mut self.below_automatic_score,
            CallGate::BelowAutomaticMargin => &mut self.below_automatic_margin,
            CallGate::Automatic => &mut self.automatic,
        } += 1;
    }
}

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FoldDiagnostics {
    pub training_profile_rows: usize,
    pub usable_models: usize,
    pub reference_labels_with_model: usize,
    pub target_labels_with_model: usize,
    pub other_reference_labels_with_model: usize,
    pub query_clips_zero: usize,
    pub query_clips_one: usize,
    pub query_clips_two: usize,
    pub query_clips_three_or_more: usize,
    pub query_seconds_zero: usize,
    pub query_seconds_under_fifteen: usize,
    pub query_seconds_fifteen_or_more: usize,
    pub first_gate: GateCounts,
    pub top_suggestion_correct: usize,
    pub top_suggestion_wrong: usize,
    pub top_suggestion_missing: usize,
    pub target_top_suggestion_correct: usize,
    pub target_top_suggestion_wrong: usize,
    pub target_top_suggestion_missing: usize,
    pub target_top_suggestion_correct_turns: usize,
    pub false_target_top_suggestion: usize,
    pub false_target_top_suggestion_turns: usize,
}

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Fold {
    pub labels: usize,
    pub reference_labels: usize,
    pub unseen_person_labels: usize,
    pub no_sample_labels: usize,
    pub correct: usize,
    pub wrong: usize,
    pub abstained: usize,
    pub target_labels: usize,
    pub target_correct: usize,
    pub false_target: usize,
    pub other_reference_labels: usize,
    pub turns: usize,
    pub reference_turns: usize,
    pub target_turns: usize,
    pub other_reference_turns: usize,
    pub target_correct_turns: usize,
    pub false_target_turns: usize,
    pub unassigned_reference_turns: usize,
    pub distinct_after: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub diagnostics: Option<FoldDiagnostics>,
}

/// Read-only, leave-one-meeting-out replay of the proposed label recognition
/// rule. Each transcript boundary is fixed. No prediction can train a profile.
pub fn evaluate(state: &IdentityState, profiles: &[VoiceProfile], target: Option<&str>) -> Fold {
    evaluate_inner(state, profiles, target, false)
}

pub fn evaluate_diagnostics(
    state: &IdentityState,
    profiles: &[VoiceProfile],
    target: Option<&str>,
) -> Fold {
    evaluate_inner(state, profiles, target, true)
}

fn evaluate_inner(
    state: &IdentityState,
    profiles: &[VoiceProfile],
    target: Option<&str>,
    diagnostics: bool,
) -> Fold {
    let target = target.map(name_key);
    let train = profiles_without_meeting(profiles, state.meeting_id);
    let models = CallModels::new(&train);
    let turns = state
        .acoustic_timeline
        .as_deref()
        .filter(|ts| !ts.is_empty())
        .unwrap_or(&state.timeline);
    let labels: BTreeSet<_> = turns
        .iter()
        .filter(|t| t.resolved_source() == AttributionSource::System)
        .map(|t| t.speaker.as_str())
        .collect();
    let mut folded = Fold {
        labels: labels.len(),
        turns: state
            .timeline
            .iter()
            .filter(|t| t.resolved_source() == AttributionSource::System)
            .count(),
        diagnostics: diagnostics.then(|| FoldDiagnostics {
            training_profile_rows: train.len(),
            usable_models: models.len(),
            ..FoldDiagnostics::default()
        }),
        ..Fold::default()
    };
    let mut predicted_names = BTreeSet::new();
    let mut unmerged = 0;
    for label in labels {
        let samples = eligible(&state.voice_samples, turns, label);
        let (matches, gate) = models.identify_with_gate(&samples);
        let guess = matches
            .iter()
            .find(|m| m.tier == MatchTier::Automatic)
            .map(|m| name_key(&m.name));
        if let Some(name) = &guess {
            predicted_names.insert(name.clone());
        } else {
            unmerged += 1;
        }
        let Some(truth) = state
            .assignment(label)
            .filter(|a| {
                matches!(a.origin, Origin::UserConfirmed | Origin::UserCorrected)
                    && !a.automatic_disabled
            })
            .and_then(|a| a.name.as_deref())
            .map(name_key)
        else {
            continue;
        };
        let n = state
            .timeline
            .iter()
            .filter(|t| t.resolved_source() == AttributionSource::System && t.speaker == label)
            .count();
        folded.reference_labels += 1;
        folded.reference_turns += n;
        if let Some(diagnostic) = &mut folded.diagnostics {
            if models.has_name_key(&truth) {
                diagnostic.reference_labels_with_model += 1;
                if let Some(target) = &target {
                    if target == &truth {
                        diagnostic.target_labels_with_model += 1;
                    } else {
                        diagnostic.other_reference_labels_with_model += 1;
                    }
                }
            }
            *match samples.len() {
                0 => &mut diagnostic.query_clips_zero,
                1 => &mut diagnostic.query_clips_one,
                2 => &mut diagnostic.query_clips_two,
                _ => &mut diagnostic.query_clips_three_or_more,
            } += 1;
            let seconds = samples.iter().map(|s| s.range.duration()).sum::<f64>();
            if seconds == 0.0 {
                diagnostic.query_seconds_zero += 1;
            } else if seconds < 15.0 {
                diagnostic.query_seconds_under_fifteen += 1;
            } else {
                diagnostic.query_seconds_fifteen_or_more += 1;
            }
            diagnostic.first_gate.record(gate);
            let top = matches.first().map(|m| name_key(&m.name));
            match top.as_ref() {
                Some(name) if name == &truth => diagnostic.top_suggestion_correct += 1,
                Some(_) => diagnostic.top_suggestion_wrong += 1,
                None => diagnostic.top_suggestion_missing += 1,
            }
            if let Some(target) = &target {
                if target == &truth {
                    match top.as_ref() {
                        Some(name) if name == target => {
                            diagnostic.target_top_suggestion_correct += 1;
                            diagnostic.target_top_suggestion_correct_turns += n;
                        }
                        Some(_) => diagnostic.target_top_suggestion_wrong += 1,
                        None => diagnostic.target_top_suggestion_missing += 1,
                    }
                } else if top.as_ref() == Some(target) {
                    diagnostic.false_target_top_suggestion += 1;
                    diagnostic.false_target_top_suggestion_turns += n;
                }
            }
        }
        if samples.is_empty() {
            folded.no_sample_labels += 1;
        }
        if !train.iter().any(|p| name_key(&p.name) == truth) {
            folded.unseen_person_labels += 1;
        }
        match &guess {
            Some(name) if name == &truth => folded.correct += 1,
            Some(_) => folded.wrong += 1,
            None => {
                folded.abstained += 1;
                folded.unassigned_reference_turns += n;
            }
        }
        if let Some(target) = &target {
            if target == &truth {
                folded.target_labels += 1;
                folded.target_turns += n;
                if guess.as_ref() == Some(target) {
                    folded.target_correct += 1;
                    folded.target_correct_turns += n;
                }
            } else {
                folded.other_reference_labels += 1;
                folded.other_reference_turns += n;
                if guess.as_ref() == Some(target) {
                    folded.false_target += 1;
                    folded.false_target_turns += n;
                }
            }
        }
    }
    folded.distinct_after = unmerged + predicted_names.len();
    folded
}
