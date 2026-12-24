//! Report-only counts. Never serialize a profile, identity, name or audio anchor.
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

use super::{
    IdentityState, Origin, VoiceProfile, eligible,
    evaluation::profiles_without_meeting,
    matcher::{CallEvidenceCounts, CallModels, call_evidence_counts},
    name_key,
};
use crate::model::AttributionSource;

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct ReferenceCounts {
    meetings: usize,
    labels: usize,
    turns: usize,
    queries_with_clips: usize,
    queries_with_two_clips: usize,
    queries_with_automatic_support: usize,
}

impl ReferenceCounts {
    fn record(&mut self, turns: usize, clips: usize, seconds: f64) {
        self.labels += 1;
        self.turns += turns;
        self.queries_with_clips += usize::from(clips > 0);
        self.queries_with_two_clips += usize::from(clips >= 2);
        self.queries_with_automatic_support += usize::from(clips >= 3 && seconds >= 15.0);
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct PersonInventory {
    // Ordinal is scoped to this report, in profile collection order.
    ordinal: usize,
    enrollment: CallEvidenceCounts,
    usable_model: bool,
    confirmed_references: ReferenceCounts,
    reference_meetings_with_held_out_model: usize,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct FoldInventory {
    // Only model flags; no meeting identifiers, dates, or paths.
    usable_profile_ordinals: Vec<usize>,
    confirmed_references: ReferenceCounts,
    confirmed_without_unique_profile: ReferenceCounts,
    unknown_labels: usize,
    unknown_turns: usize,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceInventory {
    profile_count: usize,
    meetings_examined: usize,
    confirmed_references: ReferenceCounts,
    confirmed_without_unique_profile: ReferenceCounts,
    confirmed_people_without_unique_profile: Vec<ReferenceCounts>,
    unknown_labels: usize,
    unknown_turns: usize,
    profiles: Vec<PersonInventory>,
    folds: Vec<FoldInventory>,
}

pub fn inventory(profiles: &[VoiceProfile], states: &[IdentityState]) -> VoiceInventory {
    let models = CallModels::new(profiles);
    let mut report = VoiceInventory {
        profile_count: profiles.len(),
        meetings_examined: states.len(),
        confirmed_references: Default::default(),
        confirmed_without_unique_profile: Default::default(),
        confirmed_people_without_unique_profile: Vec::new(),
        unknown_labels: 0,
        unknown_turns: 0,
        profiles: profiles
            .iter()
            .enumerate()
            .map(|(index, profile)| PersonInventory {
                ordinal: index + 1,
                enrollment: call_evidence_counts(profile),
                usable_model: models.has_profile(profile),
                confirmed_references: Default::default(),
                reference_meetings_with_held_out_model: 0,
            })
            .collect(),
        folds: Vec::new(),
    };
    let mut unmatched_people: BTreeMap<String, ReferenceCounts> = BTreeMap::new();
    for state in states {
        let train = profiles_without_meeting(profiles, state.meeting_id);
        let held_models = CallModels::new(&train);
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
        let mut fold = FoldInventory {
            usable_profile_ordinals: profiles
                .iter()
                .enumerate()
                .filter(|(_, p)| held_models.has_profile(p))
                .map(|(i, _)| i + 1)
                .collect(),
            confirmed_references: Default::default(),
            confirmed_without_unique_profile: Default::default(),
            unknown_labels: 0,
            unknown_turns: 0,
        };
        let mut seen_people = BTreeSet::new();
        let mut seen_unmatched = BTreeSet::new();
        for label in labels {
            let n = state
                .timeline
                .iter()
                .filter(|t| t.resolved_source() == AttributionSource::System && t.speaker == label)
                .count();
            let Some(truth) = state
                .assignment(label)
                .filter(|a| {
                    matches!(a.origin, Origin::UserConfirmed | Origin::UserCorrected)
                        && !a.automatic_disabled
                })
                .and_then(|a| a.name.as_deref())
                .map(name_key)
            else {
                fold.unknown_labels += 1;
                fold.unknown_turns += n;
                continue;
            };
            let samples = eligible(&state.voice_samples, turns, label);
            let clips = samples.len();
            let seconds = samples.iter().map(|s| s.range.duration()).sum();
            report.confirmed_references.record(n, clips, seconds);
            fold.confirmed_references.record(n, clips, seconds);
            let mut matching = profiles
                .iter()
                .enumerate()
                .filter(|(_, p)| name_key(&p.name) == truth);
            if let Some((i, _)) = matching.next()
                && matching.next().is_none()
            {
                let row = &mut report.profiles[i];
                row.confirmed_references.record(n, clips, seconds);
                if seen_people.insert(i) {
                    row.confirmed_references.meetings += 1;
                    row.reference_meetings_with_held_out_model +=
                        usize::from(held_models.has_profile(&profiles[i]));
                }
            } else {
                report
                    .confirmed_without_unique_profile
                    .record(n, clips, seconds);
                fold.confirmed_without_unique_profile
                    .record(n, clips, seconds);
                let row = unmatched_people.entry(truth.clone()).or_default();
                row.record(n, clips, seconds);
                if seen_unmatched.insert(truth) {
                    row.meetings += 1;
                }
            }
        }
        if fold.confirmed_references.labels > 0 {
            fold.confirmed_references.meetings = 1;
            report.confirmed_references.meetings += 1;
        }
        if fold.confirmed_without_unique_profile.labels > 0 {
            fold.confirmed_without_unique_profile.meetings = 1;
            report.confirmed_without_unique_profile.meetings += 1;
        }
        report.unknown_labels += fold.unknown_labels;
        report.unknown_turns += fold.unknown_turns;
        report.folds.push(fold);
    }
    // Sorting the anonymous count distribution by counts, not name, prevents
    // even an implicit alphabetical-order mapping from leaving the app.
    report.confirmed_people_without_unique_profile = unmatched_people.into_values().collect();
    report
        .confirmed_people_without_unique_profile
        .sort_by_key(|r| {
            (
                r.meetings,
                r.labels,
                r.turns,
                r.queries_with_clips,
                r.queries_with_two_clips,
                r.queries_with_automatic_support,
            )
        });
    report
}
