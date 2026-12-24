use crate::model::AttributionSource;

use super::{
    AudioTurn, MatchSource, MatchTier, NameMatch, VOICE_DIMENSION, VOICE_MODEL, VoiceProfile,
    VoiceSample, merged_turns, name_key,
};

pub mod call {
    pub const SAMPLE_LIMIT: usize = 16;
    pub const MINIMUM_CONSISTENCY: f64 = 0.75;
    pub const SUGGESTED_SCORE: f64 = 0.60;
    pub const AUTOMATIC_SCORE: f64 = 0.70;
    pub const AUTOMATIC_MARGIN: f64 = 0.15;
    pub const POLICY_VERSION: &str = "call-voiceprint-pooled-2";
}

#[derive(Clone, Debug, PartialEq)]
pub struct Voiceprint {
    pub vector: Vec<f32>,
    pub consistency: f64,
}

pub fn normalized(vector: &[f32]) -> Option<Vec<f32>> {
    if vector.len() != VOICE_DIMENSION || vector.iter().any(|v| !v.is_finite()) {
        return None;
    }
    let norm = vector
        .iter()
        .map(|v| f64::from(*v) * f64::from(*v))
        .sum::<f64>()
        .sqrt();
    if norm <= 0.00001 || !norm.is_finite() {
        return None;
    }
    Some(
        vector
            .iter()
            .map(|v| (f64::from(*v) / norm) as f32)
            .collect(),
    )
}

pub fn cosine(lhs: &[f32], rhs: &[f32]) -> f64 {
    let (Some(a), Some(b)) = (normalized(lhs), normalized(rhs)) else {
        return -1.0;
    };
    dot_unit(&a, &b)
}

fn dot_unit(a: &[f32], b: &[f32]) -> f64 {
    a.iter()
        .zip(b)
        .map(|(x, y)| f64::from(*x) * f64::from(*y))
        .sum()
}

pub fn voiceprint(vectors: &[&[f32]]) -> Option<Voiceprint> {
    let unit: Vec<Vec<f32>> = vectors.iter().filter_map(|v| normalized(v)).collect();
    if unit.is_empty() || unit.len() != vectors.len() {
        return None;
    }
    let mut sum = vec![0f64; VOICE_DIMENSION];
    for vector in &unit {
        for (total, value) in sum.iter_mut().zip(vector) {
            *total += f64::from(*value);
        }
    }
    let average = normalized(&sum.iter().map(|v| *v as f32).collect::<Vec<_>>())?;
    let mut agreement: Vec<f64> = unit.iter().map(|v| cosine(v, &average)).collect();
    agreement.sort_by(f64::total_cmp);
    let middle = agreement.len() / 2;
    let consistency = if agreement.len().is_multiple_of(2) {
        (agreement[middle - 1] + agreement[middle]) / 2.0
    } else {
        agreement[middle]
    };
    Some(Voiceprint {
        vector: average,
        consistency,
    })
}

pub(crate) fn sample_voiceprint(samples: &[VoiceSample]) -> Option<Voiceprint> {
    if samples.iter().any(|s| s.model != VOICE_MODEL) {
        return None;
    }
    voiceprint(
        &samples
            .iter()
            .map(|s| s.vector.as_slice())
            .collect::<Vec<_>>(),
    )
}

#[derive(Default, Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct CallEvidenceCounts {
    pub contributing_meetings: usize,
    pub independent_clips: usize,
    pub independent_seconds: f64,
    pub legacy_centroids: usize,
}

#[derive(Default)]
struct CallEvidence {
    vectors: Vec<Vec<f32>>,
    legacy: Vec<Vec<f32>>,
    counts: CallEvidenceCounts,
}

fn call_evidence(profile: &VoiceProfile) -> CallEvidence {
    let mut counts = CallEvidenceCounts::default();
    if profile.model != VOICE_MODEL {
        return CallEvidence::default();
    }
    let mut meetings = std::collections::BTreeSet::new();
    let mut seen = std::collections::BTreeSet::new();
    let mut vectors = Vec::new();
    let mut legacy = Vec::new();
    for c in &profile.contributions {
        // Old records retained one example and a label centroid. Do not count
        // the centroid as independent evidence when real samples are present.
        if c.voiceprint.is_some() && c.samples.len() == 1 {
            if c.samples[0].resolved_source() == AttributionSource::System
                && let Some(v) = c.voiceprint.as_ref().and_then(|v| normalized(v))
            {
                legacy.push(v);
                meetings.insert(c.meeting_id);
            }
            continue;
        }
        for sample in &c.samples {
            if sample.model == VOICE_MODEL
                && sample.resolved_source() == AttributionSource::System
                && sample.range.is_valid()
                && sample.range.duration() >= 3.0
                && let Some(v) = normalized(&sample.vector)
                && seen.insert((
                    c.meeting_id,
                    &c.audio_revision,
                    sample.range.start.to_bits(),
                    sample.range.end.to_bits(),
                ))
            {
                vectors.push(v);
                meetings.insert(c.meeting_id);
                counts.independent_seconds += sample.range.duration();
            }
        }
    }
    counts.contributing_meetings = meetings.len();
    counts.independent_clips = vectors.len();
    counts.legacy_centroids = legacy.len();
    CallEvidence {
        vectors,
        legacy,
        counts,
    }
}

pub(super) fn call_evidence_counts(profile: &VoiceProfile) -> CallEvidenceCounts {
    call_evidence(profile).counts
}

fn call_voiceprint(profile: &VoiceProfile) -> Option<Voiceprint> {
    let CallEvidence {
        vectors, legacy, ..
    } = call_evidence(profile);
    if vectors.len() < 3 {
        // Compatibility only: do not promote a new one-clip review to a model.
        return voiceprint(&legacy.iter().map(Vec::as_slice).collect::<Vec<_>>());
    }
    // Require an agreeing majority, not merely proximity to a mean between
    // two incompatible speakers. Score normalized embeddings without reallocating.
    let neighborhood = |seed: &[f32]| vectors.iter().filter(|v| dot_unit(seed, v) >= 0.75).count();
    let seed = vectors.iter().max_by_key(|v| neighborhood(v))?;
    let clean: Vec<_> = vectors
        .iter()
        .filter(|v| dot_unit(seed, v) >= 0.75)
        .map(Vec::as_slice)
        .collect();
    if clean.len() < 3 || clean.len() * 2 <= vectors.len() {
        return None;
    }
    voiceprint(&clean)
}

pub fn eligible(samples: &[VoiceSample], turns: &[AudioTurn], speaker: &str) -> Vec<VoiceSample> {
    if turns
        .iter()
        .find(|t| t.speaker == speaker)
        .is_some_and(|t| t.resolved_source() == AttributionSource::System)
    {
        return call_eligible(samples, turns, speaker);
    }
    let clean_turns: Vec<AudioTurn> = merged_turns(turns)
        .into_iter()
        .filter(|t| t.speaker == speaker && t.range.duration() >= 3.0)
        .collect();
    let mut selected: Vec<VoiceSample> = Vec::new();
    for turn in &clean_turns {
        let mut candidates: Vec<&VoiceSample> = samples
            .iter()
            .filter(|sample| {
                sample.speaker == speaker
                    && sample.model == VOICE_MODEL
                    && sample.range.is_valid()
                    && sample.range.duration() >= 3.0
                    && sample.range.overlap(&turn.range) >= sample.range.duration() * 0.95
                    && !turns.iter().any(|other| {
                        other.speaker != speaker
                            && other.resolved_source() == sample.resolved_source()
                            && other.range.overlap(&sample.range) > 0.02
                    })
                    && !selected
                        .iter()
                        .any(|s| s.range.overlap(&sample.range) > 0.0)
                    && normalized(&sample.vector).is_some()
            })
            .collect();
        candidates.sort_by(|a, b| b.range.duration().total_cmp(&a.range.duration()));
        if let Some(best) = candidates.first()
            && let Some(vector) = normalized(&best.vector)
        {
            let mut best = (*best).clone();
            best.vector = vector;
            selected.push(best);
        }
        if selected.len() == 8 {
            break;
        }
    }
    let consistent = selected.iter().all(|a| {
        selected
            .iter()
            .all(|b| cosine(&a.vector, &b.vector) >= 0.75)
    });
    if consistent { selected } else { Vec::new() }
}

fn call_eligible(samples: &[VoiceSample], turns: &[AudioTurn], speaker: &str) -> Vec<VoiceSample> {
    let others: Vec<&AudioTurn> = turns
        .iter()
        .filter(|t| t.speaker != speaker && t.resolved_source() == AttributionSource::System)
        .collect();
    let mut candidates: Vec<&VoiceSample> = samples
        .iter()
        .filter(|sample| {
            sample.speaker == speaker
                && sample.model == VOICE_MODEL
                && sample.resolved_source() == AttributionSource::System
                && sample.range.is_valid()
                && sample.range.duration() >= 3.0
                && !others.iter().any(|t| t.range.overlap(&sample.range) > 0.02)
        })
        .collect();
    candidates.sort_by(|a, b| b.range.duration().total_cmp(&a.range.duration()));
    let mut selected: Vec<VoiceSample> = Vec::new();
    for sample in candidates {
        if selected
            .iter()
            .any(|s| s.range.overlap(&sample.range) > 0.0)
        {
            continue;
        }
        let Some(vector) = normalized(&sample.vector) else {
            continue;
        };
        let mut sample = sample.clone();
        sample.vector = vector;
        selected.push(sample);
        if selected.len() == call::SAMPLE_LIMIT {
            break;
        }
    }
    selected.sort_by(|a, b| a.range.start.total_cmp(&b.range.start));
    selected
}

pub fn can_enroll(samples: &[VoiceSample]) -> bool {
    let Some(first) = samples.first() else {
        return false;
    };
    let is_call = first.resolved_source() == AttributionSource::System;
    if samples.len() < 3
        || samples.len() > if is_call { call::SAMPLE_LIMIT } else { 8 }
        || samples.iter().any(|s| {
            s.model != VOICE_MODEL || !s.range.is_valid() || normalized(&s.vector).is_none()
        })
        || samples.iter().any(|s| s.speaker != first.speaker)
        || samples
            .iter()
            .any(|s| s.resolved_source() != first.resolved_source())
        || samples.iter().map(|s| s.range.duration()).sum::<f64>() < 15.0
    {
        return false;
    }
    for (index, sample) in samples.iter().enumerate() {
        for other in &samples[index + 1..] {
            if sample.range.overlap(&other.range) > 0.0
                || (!is_call && cosine(&sample.vector, &other.vector) < 0.75)
            {
                return false;
            }
        }
    }
    !is_call
        || sample_voiceprint(samples).is_some_and(|p| p.consistency >= call::MINIMUM_CONSISTENCY)
}

pub(super) fn can_contribute(samples: &[VoiceSample]) -> bool {
    can_enroll(samples)
        || (!samples.is_empty()
            && samples.len() <= call::SAMPLE_LIMIT
            && samples.iter().all(|s| {
                s.resolved_source() == AttributionSource::System
                    && s.speaker == samples[0].speaker
                    && s.range.is_valid()
                    && s.range.duration() >= 3.0
                    && s.model == VOICE_MODEL
                    && normalized(&s.vector).is_some()
            })
            && samples.iter().enumerate().all(|(i, s)| {
                samples[i + 1..]
                    .iter()
                    .all(|o| s.range.overlap(&o.range) == 0.0)
            })
            && sample_voiceprint(samples)
                .is_some_and(|p| p.consistency >= call::MINIMUM_CONSISTENCY))
}

pub fn matches(samples: &[VoiceSample], profiles: &[VoiceProfile]) -> Vec<NameMatch> {
    if samples.is_empty()
        || samples.iter().any(|s| {
            s.model != VOICE_MODEL || !s.range.is_valid() || normalized(&s.vector).is_none()
        })
    {
        return Vec::new();
    }
    let domain = samples[0].resolved_source();
    if samples.iter().any(|s| s.resolved_source() != domain) {
        return Vec::new();
    }
    if domain == AttributionSource::System {
        return CallModels::new(profiles).identify(samples);
    }
    let mut scored: Vec<(&VoiceProfile, f64, f64)> = Vec::new();
    for profile in profiles.iter().filter(|p| p.model == VOICE_MODEL) {
        let exemplars: Vec<&VoiceSample> = profile
            .contributions
            .iter()
            .flat_map(|c| &c.samples)
            .filter(|s| {
                s.model == VOICE_MODEL
                    && normalized(&s.vector).is_some()
                    && s.resolved_source() == domain
            })
            .collect();
        if exemplars.len() < 3 {
            continue;
        }
        let scores: Vec<f64> = samples
            .iter()
            .map(|sample| {
                exemplars
                    .iter()
                    .map(|e| cosine(&sample.vector, &e.vector))
                    .fold(-1.0, f64::max)
            })
            .collect();
        let mean = scores.iter().sum::<f64>() / scores.len() as f64;
        let minimum = scores.iter().copied().fold(f64::INFINITY, f64::min);
        scored.push((profile, mean, minimum));
    }
    scored.sort_by(|a, b| b.1.total_cmp(&a.1));
    let seconds: f64 = samples.iter().map(|s| s.range.duration()).sum();
    scored
        .into_iter()
        .take(3)
        .filter(|(_, mean, minimum)| *mean >= 0.72 && *minimum >= 0.65)
        .map(|(profile, mean, _)| {
            name_match(profile, samples, MatchTier::Suggested, seconds, mean, None)
        })
        .collect()
}

pub(super) struct CallModels<'a>(Vec<(&'a VoiceProfile, Voiceprint)>);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CallGate {
    NoSamples,
    TooFewForSuggestion,
    InconsistentQuery,
    NoModels,
    BelowSuggestionScore,
    TooFewForAutomatic,
    BelowAutomaticDuration,
    BelowAutomaticScore,
    BelowAutomaticMargin,
    Automatic,
}

impl<'a> CallModels<'a> {
    pub(super) fn new(profiles: &'a [VoiceProfile]) -> Self {
        Self(
            profiles
                .iter()
                .filter_map(|profile| {
                    if profiles
                        .iter()
                        .filter(|p| {
                            p.model == profile.model && name_key(&p.name) == name_key(&profile.name)
                        })
                        .count()
                        != 1
                    {
                        return None;
                    }
                    Some((profile, call_voiceprint(profile)?))
                })
                .collect(),
        )
    }

    pub(super) fn identify(&self, samples: &[VoiceSample]) -> Vec<NameMatch> {
        self.identify_with_gate(samples).0
    }

    pub(super) fn len(&self) -> usize {
        self.0.len()
    }

    pub(super) fn has_profile(&self, profile: &VoiceProfile) -> bool {
        self.0
            .iter()
            .any(|(p, _)| p.id == profile.id && p.model == profile.model)
    }

    pub(super) fn has_name_key(&self, key: &str) -> bool {
        self.0
            .iter()
            .any(|(profile, _)| name_key(&profile.name) == key)
    }

    pub(super) fn identify_with_gate(&self, samples: &[VoiceSample]) -> (Vec<NameMatch>, CallGate) {
        call_matches(samples, self)
    }
}

fn call_matches(samples: &[VoiceSample], models: &CallModels<'_>) -> (Vec<NameMatch>, CallGate) {
    if samples.is_empty() {
        return (Vec::new(), CallGate::NoSamples);
    }
    if samples.len() < 2 {
        return (Vec::new(), CallGate::TooFewForSuggestion);
    }
    let Some(query) =
        sample_voiceprint(samples).filter(|q| q.consistency >= call::MINIMUM_CONSISTENCY)
    else {
        return (Vec::new(), CallGate::InconsistentQuery);
    };
    let mut scored: Vec<(&VoiceProfile, f64)> = models
        .0
        .iter()
        .map(|(profile, remembered)| (*profile, cosine(&query.vector, &remembered.vector)))
        .collect();
    scored.sort_by(|a, b| b.1.total_cmp(&a.1));
    let seconds: f64 = samples.iter().map(|s| s.range.duration()).sum();
    let Some((best, score)) = scored.first() else {
        return (Vec::new(), CallGate::NoModels);
    };
    let competing_score = |profile: &VoiceProfile| {
        let name = name_key(&profile.name);
        scored
            .iter()
            .filter(|(other, _)| name_key(&other.name) != name)
            .map(|(_, score)| *score)
            .fold(-1.0, f64::max)
    };
    let gate = if *score < call::SUGGESTED_SCORE {
        CallGate::BelowSuggestionScore
    } else {
        automatic_gate(samples.len(), seconds, *score, competing_score(best))
    };
    let matches = scored
        .iter()
        .take(3)
        .filter(|(_, score)| *score >= call::SUGGESTED_SCORE)
        .map(|(profile, score)| {
            let next = competing_score(profile);
            let automatic =
                automatic_gate(samples.len(), seconds, *score, next) == CallGate::Automatic;
            name_match(
                profile,
                samples,
                if automatic {
                    MatchTier::Automatic
                } else {
                    MatchTier::Suggested
                },
                seconds,
                *score,
                Some(call::POLICY_VERSION),
            )
        })
        .collect();
    (matches, gate)
}

fn automatic_gate(clips: usize, seconds: f64, score: f64, next: f64) -> CallGate {
    if clips < 3 {
        CallGate::TooFewForAutomatic
    } else if seconds < 15.0 {
        CallGate::BelowAutomaticDuration
    } else if score < call::AUTOMATIC_SCORE {
        CallGate::BelowAutomaticScore
    } else if score - next < call::AUTOMATIC_MARGIN {
        CallGate::BelowAutomaticMargin
    } else {
        CallGate::Automatic
    }
}

fn name_match(
    profile: &VoiceProfile,
    samples: &[VoiceSample],
    tier: MatchTier,
    seconds: f64,
    score: f64,
    policy: Option<&str>,
) -> NameMatch {
    NameMatch {
        name: profile.name.clone(),
        participant_reference: crate::ids::uuid_upper(&profile.id),
        tier,
        source: MatchSource::Profile,
        support_seconds: seconds,
        independent_turns: samples.len(),
        support_fraction: score,
        contradiction_seconds: 0.0,
        evidence: samples.iter().take(8).map(|s| s.range).collect(),
        profile_id: Some(profile.id),
        profile_revision: Some(profile.revision),
        policy_version: policy
            .map(str::to_string)
            .unwrap_or_else(super::default_policy_version),
    }
}
