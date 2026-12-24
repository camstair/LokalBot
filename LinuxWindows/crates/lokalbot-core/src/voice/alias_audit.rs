//! Read-only reconciliation of display names and sealed identity evidence.
//! A transcript alias is not proof of a human naming decision.
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

use super::{
    IdentityState, MatchTier, Origin, VoiceProfile, eligible, matcher::CallModels, name_key,
    profiles_without_meeting, transcript_signature,
};
use crate::model::{AttributionSource, Transcript};

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct Count {
    labels: usize,
    turns: usize,
}

impl Count {
    fn record(&mut self, turns: usize) {
        self.labels += 1;
        self.turns += turns;
    }
}

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct Sources {
    system: Count,
    microphone: Count,
    unknown_or_mixed: Count,
}

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct ProvisionalAgreement {
    compared: Count,
    alias_model_available: Count,
    automatic_agrees: Count,
    automatic_disagrees: Count,
    automatic_abstains: Count,
    top_suggestion_agrees: Count,
    top_suggestion_disagrees: Count,
    top_suggestion_missing: Count,
}

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AliasAudit {
    state_alignment: &'static str,
    raw_labels: usize,
    raw_turns: usize,
    raw_sources: Sources,
    displayed_alias: Count,
    displayed_alias_sources: Sources,
    distinct_display_names: usize,
    repeated_display_name_groups: usize,
    orphan_alias_keys: usize,
    ambiguous_alias: Count,
    no_displayed_alias: Count,
    aligned_confirmed_without_alias: Count,
    sealed_system_labels: usize,
    sealed_system_turns: usize,
    aligned_confirmed_agrees: Count,
    aligned_conflict: Count,
    aligned_disabled: Count,
    aligned_legacy_agrees: Count,
    aligned_automatic_agrees: Count,
    aligned_alias_only: Count,
    unlinked_alias: Count,
    provisional_alias_agreement: ProvisionalAgreement,
    provisional_ineligible: Count,
}

fn source_bucket(sources: &mut Sources, source: AttributionSource) -> &mut Count {
    match source {
        AttributionSource::System => &mut sources.system,
        AttributionSource::Microphone => &mut sources.microphone,
        AttributionSource::Unknown => &mut sources.unknown_or_mixed,
    }
}

pub fn alias_audit(
    transcript: &Transcript,
    state: Option<&IdentityState>,
    profiles: &[VoiceProfile],
) -> AliasAudit {
    // A label may have mixed sources. Never treat mixed/unknown as clean system
    // audio even if its display name happens to match a remembered person.
    let mut raw: BTreeMap<String, (usize, AttributionSource)> = BTreeMap::new();
    for segment in &transcript.segments {
        let key = Transcript::canonical_speaker_key(&segment.speaker);
        let source = Transcript::resolved_attribution(segment).source;
        let entry = raw.entry(key).or_insert((0, source));
        entry.0 += 1;
        if entry.1 != source {
            entry.1 = AttributionSource::Unknown;
        }
    }
    let mut aliases: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (key, name) in &transcript.speaker_aliases {
        let label = Transcript::canonical_speaker_key(key);
        let normalized = name_key(name);
        if !normalized.is_empty() && normalized != name_key(&Transcript::default_speaker_name(key))
        {
            aliases.entry(label).or_default().insert(normalized);
        }
    }
    let mut report = AliasAudit {
        state_alignment: match state {
            None => "missingOrUnreadable",
            Some(s) if s.revision == 0 => "noSealedRevision",
            Some(s) if s.transcript_signature.is_none() => "unverifiedSignature",
            Some(s)
                if s.transcript_signature.as_deref()
                    == Some(transcript_signature(transcript).as_str()) =>
            {
                "matchedSignature"
            }
            Some(_) => "differentSignature",
        },
        raw_labels: raw.len(),
        raw_turns: transcript.segments.len(),
        orphan_alias_keys: aliases.keys().filter(|key| !raw.contains_key(*key)).count(),
        ..Default::default()
    };
    let mut names: BTreeMap<String, usize> = BTreeMap::new();
    let sealed_turns = state.map(|s| {
        s.acoustic_timeline
            .as_deref()
            .filter(|ts| !ts.is_empty())
            .unwrap_or(&s.timeline)
    });
    let sealed_labels: BTreeSet<&str> = sealed_turns
        .into_iter()
        .flatten()
        .filter(|t| t.resolved_source() == AttributionSource::System)
        .map(|t| t.speaker.as_str())
        .collect();
    report.sealed_system_labels = sealed_labels.len();
    report.sealed_system_turns = state.map_or(0, |s| {
        s.timeline
            .iter()
            .filter(|t| t.resolved_source() == AttributionSource::System)
            .count()
    });
    let aligned = state.filter(|_| report.state_alignment == "matchedSignature");
    let train = aligned
        .map(|s| profiles_without_meeting(profiles, s.meeting_id))
        .unwrap_or_default();
    let models = CallModels::new(&train);
    for (label, (n, source)) in &raw {
        let n = *n;
        source_bucket(&mut report.raw_sources, *source).record(n);
        let assignment = aligned.and_then(|s| s.assignment(label));
        let Some(alias_set) = aliases.get(label) else {
            report.no_displayed_alias.record(n);
            if assignment.is_some_and(|a| {
                matches!(a.origin, Origin::UserConfirmed | Origin::UserCorrected)
                    && !a.automatic_disabled
                    && a.name.is_some()
            }) {
                report.aligned_confirmed_without_alias.record(n);
            }
            continue;
        };
        report.displayed_alias.record(n);
        source_bucket(&mut report.displayed_alias_sources, *source).record(n);
        if alias_set.len() != 1 {
            report.ambiguous_alias.record(n);
            continue;
        }
        let Some(alias) = alias_set.first() else {
            continue;
        };
        *names.entry(alias.clone()).or_default() += 1;
        // State assignments remain authoritative for trusted reference counts.
        // Audit alias provenance separately; never promote an alias to an assignment.
        if aligned.is_none() {
            report.unlinked_alias.record(n);
            continue;
        }
        if let Some(a) = assignment {
            if a.automatic_disabled {
                report.aligned_disabled.record(n);
                continue;
            }
            if let Some(name) = a.name.as_deref() {
                if name_key(name) != *alias {
                    report.aligned_conflict.record(n);
                    continue;
                }
                match a.origin {
                    Origin::UserConfirmed | Origin::UserCorrected => {
                        report.aligned_confirmed_agrees.record(n);
                        continue;
                    }
                    Origin::Legacy => report.aligned_legacy_agrees.record(n),
                    _ => report.aligned_automatic_agrees.record(n),
                }
            } else {
                report.aligned_alias_only.record(n);
            }
        } else {
            report.aligned_alias_only.record(n);
        }
        // Candidate comparison is separate from confirmed evaluation. Never
        // invent ground truth; labels with conflicting/disabled/stale state,
        // unresolved or mixed audio, or absent acoustic evidence are excluded.
        let (Some(state), Some(turns)) = (aligned, sealed_turns) else {
            continue;
        };
        if *source != AttributionSource::System
            || !sealed_labels.contains(label.as_str())
            || !transcript.can_confirm_speaker(label)
            || label.ends_with(" unclear")
            || label == "them"
            || label.starts_with("unresolved-")
        {
            report.provisional_ineligible.record(n);
            continue;
        }
        let samples = eligible(&state.voice_samples, turns, label);
        let matches = models.identify(&samples);
        let p = &mut report.provisional_alias_agreement;
        p.compared.record(n);
        if models.has_name_key(alias) {
            p.alias_model_available.record(n);
        }
        // Match outcomes are per raw acoustic label. Never infer that turns
        // sharing a display alias are independently verified.
        match matches.iter().find(|m| m.tier == MatchTier::Automatic) {
            Some(m) if name_key(&m.name) == *alias => p.automatic_agrees.record(n),
            Some(_) => p.automatic_disagrees.record(n),
            None => p.automatic_abstains.record(n),
        }
        match matches.first() {
            Some(m) if name_key(&m.name) == *alias => p.top_suggestion_agrees.record(n),
            Some(_) => p.top_suggestion_disagrees.record(n),
            None => p.top_suggestion_missing.record(n),
        }
    }
    report.distinct_display_names = names.len();
    report.repeated_display_name_groups = names.values().filter(|n| **n > 1).count();
    report
}
