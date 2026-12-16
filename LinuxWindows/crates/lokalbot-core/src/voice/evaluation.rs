use super::{
    IdentityState, MatchTier, Origin, VoiceProfile, eligible, matcher::CallModels, name_key,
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
}

/// Read-only, leave-one-meeting-out replay of the proposed label recognition
/// rule. Each transcript boundary is fixed. No prediction can train a profile.
pub fn evaluate(state: &IdentityState, profiles: &[VoiceProfile], target: Option<&str>) -> Fold {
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
        ..Fold::default()
    };
    let mut predicted_names = BTreeSet::new();
    let mut unmerged = 0;
    for label in labels {
        let samples = eligible(&state.voice_samples, turns, label);
        let guess = models
            .identify(&samples)
            .into_iter()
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
