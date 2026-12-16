use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;

use aes_gcm::aead::{Aead as _, AeadCore as _, KeyInit as _, OsRng, Payload};
use aes_gcm::{Aes256Gcm, Key, Nonce};
use chrono::{DateTime, Duration, Utc};
use parking_lot::Mutex;
use serde::Serialize;
use serde::de::DeserializeOwned;
use uuid::Uuid;

use crate::model::{AttributionSource, Meeting};

use super::{
    Assignment, Contribution, Decision, DecisionAction, EVIDENCE_FOLDER, IDENTITY_FILE,
    IdentityState, PROFILES_FILE, ProfileDatabase, ReviewMask, ReviewedTurn, VOICE_MODEL,
    VoiceProfile, VoiceSample, matcher::can_contribute,
};

const NONCE_BYTES: usize = 12;
const MAXIMUM_FILE_BYTES: u64 = 16 * 1024 * 1024;
const MAXIMUM_DECISIONS: usize = 512;
const MAXIMUM_PROFILES: usize = 250;
const MAXIMUM_CONTRIBUTIONS: usize = 24;
const REVIEW_REVISION_PREFIX: &str = "confirmed-review:";

#[derive(Debug, thiserror::Error)]
pub enum Failure {
    #[error("Speaker information changed. Reopen the speaker to review the current result.")]
    Stale,
    #[error("This meeting or remembered person was removed.")]
    Deleted,
    #[error("Local speaker information could not be authenticated.")]
    Corrupt,
    #[error("Speaker evidence reached its storage limit.")]
    TooLarge,
    #[error("Speaker evidence was deleted or expired while this result was being prepared.")]
    EvidenceExpired,
    #[error("{0}")]
    Io(#[from] std::io::Error),
    #[error("The key that protects remembered voices is not available: {0}")]
    KeyUnavailable(String),
    #[error("{0}")]
    Encoding(#[from] serde_json::Error),
}

pub struct Store {
    root: PathBuf,
    key: [u8; 32],
    has_secret: fn(&str) -> bool,
    lock: Mutex<BTreeSet<Uuid>>,
}

impl Store {
    pub fn new(root: PathBuf, key: [u8; 32], has_secret: fn(&str) -> bool) -> Self {
        Self {
            root,
            key,
            has_secret,
            lock: Mutex::new(BTreeSet::new()),
        }
    }

    pub fn profiles_exist(&self) -> bool {
        self.root.join(PROFILES_FILE).is_file()
    }

    fn identity_relative(meeting: &Meeting) -> String {
        format!(
            "{}/{EVIDENCE_FOLDER}/{IDENTITY_FILE}",
            meeting.relative_path.trim_end_matches('/')
        )
    }

    fn seal<T: Serialize>(&self, value: &T, relative: &str) -> Result<Vec<u8>, Failure> {
        let clear = serde_json::to_vec(value)?;
        let cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(&self.key));
        let nonce = Aes256Gcm::generate_nonce(&mut OsRng);
        let aad = format!("/{relative}");
        let sealed = cipher
            .encrypt(
                &nonce,
                Payload {
                    msg: &clear,
                    aad: aad.as_bytes(),
                },
            )
            .map_err(|_| Failure::Corrupt)?;
        let mut out = Vec::with_capacity(NONCE_BYTES + sealed.len());
        out.extend_from_slice(&nonce);
        out.extend_from_slice(&sealed);
        Ok(out)
    }

    fn unseal<T: DeserializeOwned>(&self, data: &[u8], relative: &str) -> Result<T, Failure> {
        if data.len() < NONCE_BYTES {
            return Err(Failure::Corrupt);
        }
        let (nonce, body) = data.split_at(NONCE_BYTES);
        let cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(&self.key));
        let aad = format!("/{relative}");
        let clear = cipher
            .decrypt(
                Nonce::from_slice(nonce),
                Payload {
                    msg: body,
                    aad: aad.as_bytes(),
                },
            )
            .map_err(|_| Failure::Corrupt)?;
        serde_json::from_slice(&clear).map_err(|_| Failure::Corrupt)
    }

    fn read<T: DeserializeOwned>(&self, relative: &str) -> Result<Option<T>, Failure> {
        let path = self.root.join(relative);
        let size = match fs::metadata(&path) {
            Ok(meta) => meta.len(),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(err.into()),
        };
        if size > MAXIMUM_FILE_BYTES {
            return Err(Failure::TooLarge);
        }
        let data = fs::read(&path)?;
        self.unseal(&data, relative).map(Some)
    }

    fn write<T: Serialize>(&self, value: &T, relative: &str) -> Result<(), Failure> {
        let sealed = self.seal(value, relative)?;
        if sealed.len() as u64 > MAXIMUM_FILE_BYTES {
            return Err(Failure::TooLarge);
        }
        crate::library::write_atomic(&self.root.join(relative), &sealed)?;
        Ok(())
    }

    fn check_meeting(&self, meeting: &Meeting, deleted: &BTreeSet<Uuid>) -> Result<(), Failure> {
        let meta = self
            .root
            .join(&meeting.relative_path)
            .join(crate::library::META_FILE);
        if deleted.contains(&meeting.id) || !meta.is_file() {
            return Err(Failure::Deleted);
        }
        Ok(())
    }

    fn state_inner(
        &self,
        meeting: &Meeting,
        deleted: &BTreeSet<Uuid>,
    ) -> Result<IdentityState, Failure> {
        self.check_meeting(meeting, deleted)?;
        let value: IdentityState = self
            .read(&Self::identity_relative(meeting))?
            .unwrap_or_else(|| IdentityState::new(meeting.id));
        if value.schema_version != 1 || value.meeting_id != meeting.id {
            return Err(Failure::Corrupt);
        }
        Ok(value)
    }

    pub fn state(&self, meeting: &Meeting) -> Result<IdentityState, Failure> {
        let deleted = self.lock.lock();
        self.state_inner(meeting, &deleted)
    }

    pub fn commit(
        &self,
        proposed: IdentityState,
        meeting: &Meeting,
        expected_revision: u64,
        expected_profile_revision: Option<u64>,
        expected_evidence_revision: Option<u64>,
    ) -> Result<IdentityState, Failure> {
        let deleted = self.lock.lock();
        self.commit_inner(
            proposed,
            meeting,
            expected_revision,
            expected_profile_revision,
            expected_evidence_revision,
            &deleted,
        )
    }

    fn commit_inner(
        &self,
        proposed: IdentityState,
        meeting: &Meeting,
        expected_revision: u64,
        expected_profile_revision: Option<u64>,
        expected_evidence_revision: Option<u64>,
        deleted: &BTreeSet<Uuid>,
    ) -> Result<IdentityState, Failure> {
        let current = self.state_inner(meeting, deleted)?;
        if expected_evidence_revision.is_some_and(|e| current.evidence_revision != e) {
            return Err(Failure::EvidenceExpired);
        }
        if current.revision != expected_revision {
            return Err(Failure::Stale);
        }
        if let Some(expected) = expected_profile_revision
            && self.profiles_inner()?.revision != expected
        {
            return Err(Failure::Stale);
        }
        let mut next = proposed;
        next.revision = current.revision + 1;
        if next.decisions.len() > MAXIMUM_DECISIONS {
            next.decisions
                .drain(..next.decisions.len() - MAXIMUM_DECISIONS);
        }
        self.write(&next, &Self::identity_relative(meeting))?;
        Ok(next)
    }

    fn remove_retired_observations(&self, meeting: &Meeting) -> Result<(), Failure> {
        let folder = self.root.join(&meeting.relative_path).join(EVIDENCE_FOLDER);
        let entries = match fs::read_dir(&folder) {
            Ok(entries) => entries,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(err) => return Err(err.into()),
        };
        for entry in entries {
            let entry = entry?;
            if entry.file_name() == IDENTITY_FILE {
                continue;
            }
            let path = entry.path();
            if path.is_dir() {
                fs::remove_dir_all(path)?;
            } else {
                fs::remove_file(path)?;
            }
        }
        Ok(())
    }

    pub fn erase_evidence(&self, meeting: &Meeting) -> Result<(), Failure> {
        let deleted = self.lock.lock();
        self.erase_inner(meeting, &deleted)
    }

    fn erase_inner(&self, meeting: &Meeting, deleted: &BTreeSet<Uuid>) -> Result<(), Failure> {
        self.check_meeting(meeting, deleted)?;
        self.remove_retired_observations(meeting)?;
        let mut saved = self.state_inner(meeting, deleted)?;
        saved.evidence_revision += 1;
        saved.suggestions.clear();
        saved.voice_samples.clear();
        saved.microphone_sample_diagnostics = None;
        saved.timeline.clear();
        saved.acoustic_timeline = Some(Vec::new());
        for assignment in &mut saved.assignments {
            assignment.matched = None;
            assignment.supporting_matches = None;
        }
        let revision = saved.revision;
        self.commit_inner(saved, meeting, revision, None, None, deleted)?;
        Ok(())
    }

    pub fn expire(
        &self,
        meetings: &[Meeting],
        retention_days: u32,
        now: DateTime<Utc>,
    ) -> Result<(), Failure> {
        let cutoff = now - Duration::days(i64::from(retention_days));
        let deleted = self.lock.lock();
        for meeting in meetings {
            let folder = self.root.join(&meeting.relative_path).join(EVIDENCE_FOLDER);
            if !folder.is_dir() {
                continue;
            }
            if meeting.started_at < cutoff {
                match self.erase_inner(meeting, &deleted) {
                    Err(Failure::Corrupt) => log::info!(
                        "speaker evidence not expired meeting={}: can't be opened here",
                        meeting.id
                    ),
                    other => other?,
                }
            } else {
                self.remove_retired_observations(meeting)?;
            }
        }
        Ok(())
    }

    fn profiles_inner(&self) -> Result<ProfileDatabase, Failure> {
        let mut database: ProfileDatabase = self.read(PROFILES_FILE)?.unwrap_or_default();
        if database.schema_version != 1 {
            return Err(Failure::Corrupt);
        }
        consolidate_profiles(&mut database);
        Ok(database)
    }

    pub fn profiles(&self) -> Result<ProfileDatabase, Failure> {
        let _guard = self.lock.lock();
        let mut db = self.profiles_inner()?;
        let masks = &db.review_masks;
        for profile in &mut db.profiles {
            for contribution in &mut profile.contributions {
                if contribution
                    .audio_revision
                    .starts_with(REVIEW_REVISION_PREFIX)
                {
                    continue;
                }
                let Some(reviewed) = masks.get(&contribution.meeting_id) else {
                    continue;
                };
                let conflict = |sample: &VoiceSample| {
                    reviewed.iter().any(|r| {
                        sample.resolved_source() == AttributionSource::System
                            && r.range.overlap(&sample.range) > 0.02
                    })
                };
                let invalid_legacy = contribution.voiceprint.is_some()
                    && contribution
                        .samples
                        .iter()
                        .any(|s| reviewed.iter().any(|r| r.label == s.speaker));
                if invalid_legacy {
                    contribution.voiceprint = None;
                    contribution.samples.clear();
                } else {
                    contribution.samples.retain(|s| !conflict(s));
                }
            }
            profile.contributions.retain(|c| !c.samples.is_empty());
        }
        db.profiles.retain(|p| !p.contributions.is_empty());
        Ok(db)
    }

    pub fn replace_review(
        &self,
        meeting: &Meeting,
        expected_revision: u64,
        reviewed: &[ReviewedTurn],
    ) -> Result<usize, Failure> {
        let deleted = self.lock.lock();
        let state = self.state_inner(meeting, &deleted)?;
        let mut database = self.profiles_inner()?;
        if state.revision != expected_revision
            || meeting.is_sample()
            || meeting.is_live()
            || database.deleted_meetings.contains(&meeting.id)
        {
            return Err(Failure::Stale);
        }
        let old: Vec<_> = database
            .profiles
            .iter()
            .flat_map(|p| &p.contributions)
            .filter(|c| {
                c.meeting_id == meeting.id && c.audio_revision.starts_with(REVIEW_REVISION_PREFIX)
            })
            .map(|c| (c.speaker_id, c.decision_id))
            .collect();
        for p in &mut database.profiles {
            p.contributions
                .retain(|c| !old.contains(&(c.speaker_id, c.decision_id)));
        }
        let mut valid = Vec::new();
        for item in reviewed.iter().filter(|r| r.range.is_valid()) {
            if state.timeline.iter().any(|t| {
                t.speaker == item.label
                    && t.resolved_source() == AttributionSource::System
                    && t.range.overlap(&item.range) >= item.range.duration() * 0.95
            }) && let Some(name) = self.safe_name(&item.name)
            {
                valid.push((item, name));
            }
        }
        database.review_masks.remove(&meeting.id);
        if !valid.is_empty() {
            database.review_masks.insert(
                meeting.id,
                valid
                    .iter()
                    .map(|(r, _)| ReviewMask {
                        label: r.label.clone(),
                        range: r.range,
                    })
                    .collect(),
            );
        }
        let turns = state
            .acoustic_timeline
            .as_deref()
            .filter(|t| !t.is_empty())
            .unwrap_or(&state.timeline);
        let mut grouped: std::collections::BTreeMap<String, (String, Vec<VoiceSample>)> =
            Default::default();
        let labels: BTreeSet<_> = valid.iter().map(|(r, _)| r.label.as_str()).collect();
        for label in labels {
            for sample in super::eligible(&state.voice_samples, turns, label) {
                if sample.resolved_source() != AttributionSource::System {
                    continue;
                }
                let overlaps: Vec<_> = valid
                    .iter()
                    .filter(|(r, _)| r.label == label && r.range.overlap(&sample.range) > 0.0)
                    .collect();
                let Some((_, name)) = overlaps.first().copied() else {
                    continue;
                };
                let key = super::name_key(name);
                if overlaps.iter().any(|(_, n)| super::name_key(n) != key) {
                    continue;
                }
                let covered: f64 = super::union(overlaps.iter().map(|(r, _)| r.range))
                    .iter()
                    .map(|r| r.overlap(&sample.range))
                    .sum();
                if covered < sample.range.duration() * 0.95 {
                    continue;
                }
                grouped
                    .entry(key)
                    .or_insert_with(|| (name.clone(), Vec::new()))
                    .1
                    .push(sample);
            }
        }
        let mut count = 0;
        for (name, mut samples) in grouped.into_values() {
            samples.retain(|s| {
                !database.revoked_decision_ids.contains(&review_id(
                    meeting.id,
                    &name,
                    std::slice::from_ref(s),
                ))
            });
            if samples.is_empty() {
                continue;
            }
            samples.sort_by(|a, b| b.range.duration().total_cmp(&a.range.duration()));
            samples.truncate(super::call::SAMPLE_LIMIT);
            let id = review_id(meeting.id, &name, &samples);
            if database.revoked_decision_ids.contains(&id) {
                continue;
            }
            count += samples.len();
            Self::add_to_database(
                Contribution {
                    meeting_id: meeting.id,
                    speaker_id: id,
                    decision_id: id,
                    audio_revision: format!("{REVIEW_REVISION_PREFIX}{}", state.audio_revision),
                    confirmed_at: Utc::now(),
                    samples,
                    voiceprint: None,
                },
                &name,
                None,
                None,
                &mut database,
            )?;
        }
        database.profiles.retain(|p| !p.contributions.is_empty());
        database.revision += 1;
        self.write(&database, PROFILES_FILE)?;
        Ok(count)
    }

    pub fn enroll(
        &self,
        meeting: &Meeting,
        assignment: &Assignment,
        decision: &Decision,
        samples: &[VoiceSample],
        profile_id: Option<Uuid>,
        expected_database_revision: u64,
    ) -> Result<Uuid, Failure> {
        let deleted = self.lock.lock();
        self.check_meeting(meeting, &deleted)?;
        let mut database = self.profiles_inner()?;
        if let Some(existing) = database
            .profiles
            .iter()
            .find(|p| p.contributions.iter().any(|c| c.decision_id == decision.id))
        {
            return Ok(existing.id);
        }
        let allowed =
            decision.action == DecisionAction::Assign || decision.action.confirms_identity();
        let name = match assignment.name.clone() {
            Some(name)
                if database.revision == expected_database_revision
                    && !database.deleted_meetings.contains(&meeting.id)
                    && !database.revoked_decision_ids.contains(&decision.id)
                    && assignment.origin.is_protected()
                    && allowed
                    && can_contribute(samples) =>
            {
                name
            }
            _ => return Err(Failure::Stale),
        };
        let durable = self.state_inner(meeting, &deleted)?;
        let latest = durable
            .decisions
            .iter()
            .rev()
            .find(|d| d.speaker_id == assignment.id)
            .map(|d| d.id);
        let still_named = durable
            .assignments
            .iter()
            .any(|a| a.id == assignment.id && a.name == assignment.name && a.origin.is_protected());
        if latest != Some(decision.id) || !still_named {
            return Err(Failure::Stale);
        }
        self.add(
            contribution(
                meeting,
                assignment,
                decision.id,
                decision.confirmed_at,
                samples,
            ),
            &name,
            assignment.is_local_user,
            profile_id,
            &mut database,
        )
    }

    pub fn enroll_saved_name(
        &self,
        meeting: &Meeting,
        assignment_id: Uuid,
        samples: &[VoiceSample],
        profile_id: Option<Uuid>,
        expected_database_revision: u64,
    ) -> Result<Uuid, Failure> {
        let deleted = self.lock.lock();
        self.check_meeting(meeting, &deleted)?;
        let mut database = self.profiles_inner()?;
        let durable = self.state_inner(meeting, &deleted)?;
        let Some(assignment) = durable.assignments.iter().find(|a| a.id == assignment_id) else {
            return Err(Failure::Stale);
        };
        let Some(name) = assignment.name.clone().filter(|_| {
            matches!(
                assignment.origin,
                super::Origin::UserConfirmed | super::Origin::UserCorrected
            ) && !assignment.automatic_disabled
        }) else {
            return Err(Failure::Stale);
        };
        let decision = durable
            .decisions
            .iter()
            .rev()
            .find(|d| d.speaker_id == assignment_id && d.action.changes_attribution());
        if decision
            .is_some_and(|d| d.action != DecisionAction::Assign && !d.action.confirms_identity())
        {
            return Err(Failure::Stale);
        }
        let decision_id = decision.map_or(assignment_id, |d| d.id);
        let existing = database.profiles.iter().find_map(|p| {
            p.contributions
                .iter()
                .find(|c| {
                    c.decision_id == decision_id
                        || (c.meeting_id == meeting.id && c.speaker_id == assignment_id)
                })
                .map(|c| (p.id, c.voiceprint.is_some(), super::name_key(&p.name)))
        });
        let mut profile_id = profile_id;
        if let Some((id, legacy, key)) = existing {
            if !legacy || key != super::name_key(&name) {
                return Ok(id);
            }
            profile_id = Some(id);
        }
        if database.revision != expected_database_revision
            || database.deleted_meetings.contains(&meeting.id)
            || database.revoked_decision_ids.contains(&decision_id)
            || !can_contribute(samples)
        {
            return Err(Failure::Stale);
        }
        let confirmed = decision.map_or_else(Utc::now, |d| d.confirmed_at);
        let local_user = assignment.is_local_user;
        let contribution = contribution(meeting, assignment, decision_id, confirmed, samples);
        self.add(contribution, &name, local_user, profile_id, &mut database)
    }

    fn add(
        &self,
        contribution: Contribution,
        name: &str,
        is_local_user: Option<bool>,
        profile_id: Option<Uuid>,
        database: &mut ProfileDatabase,
    ) -> Result<Uuid, Failure> {
        let target =
            Self::add_to_database(contribution, name, is_local_user, profile_id, database)?;
        self.write(&*database, PROFILES_FILE)?;
        Ok(target)
    }

    fn add_to_database(
        contribution: Contribution,
        name: &str,
        is_local_user: Option<bool>,
        profile_id: Option<Uuid>,
        database: &mut ProfileDatabase,
    ) -> Result<Uuid, Failure> {
        let key = super::name_key(name);
        if profile_id.is_some_and(|id| database.forgotten_profiles.contains(&id)) {
            return Err(Failure::Deleted);
        }
        let profile_id = profile_id.filter(|id| {
            database
                .profiles
                .iter()
                .any(|p| p.id == *id && super::name_key(&p.name) == key)
        });
        let named = database
            .profiles
            .iter()
            .find(|p| p.model == VOICE_MODEL && super::name_key(&p.name) == key);
        let target = named
            .map(|p| p.id)
            .or(profile_id)
            .unwrap_or_else(Uuid::new_v4);
        if database.forgotten_profiles.contains(&target) {
            return Err(Failure::Deleted);
        }
        if let Some(profile) = database.profiles.iter_mut().find(|p| p.id == target) {
            if profile.model != VOICE_MODEL {
                return Err(Failure::Stale);
            }
            if let (Some(existing), Some(new)) = (profile.is_local_user, is_local_user)
                && existing != new
            {
                return Err(Failure::Stale);
            }
            if is_local_user.is_some() {
                profile.is_local_user = is_local_user;
            }
            profile.contributions.retain(|c| {
                c.meeting_id != contribution.meeting_id || c.speaker_id != contribution.speaker_id
            });
            profile.contributions.push(contribution);
            if profile.contributions.len() > MAXIMUM_CONTRIBUTIONS {
                let extra = profile.contributions.len() - MAXIMUM_CONTRIBUTIONS;
                profile.contributions.drain(..extra);
            }
            if !profile.confirmed_names.iter().any(|n| n == name) {
                profile.confirmed_names.push(name.to_string());
            }
            profile.revision += 1;
        } else {
            if profile_id.is_some() {
                return Err(Failure::Deleted);
            }
            if database.profiles.len() >= MAXIMUM_PROFILES {
                return Err(Failure::TooLarge);
            }
            database.profiles.push(VoiceProfile {
                id: target,
                name: name.to_string(),
                is_local_user,
                confirmed_names: vec![name.to_string()],
                revision: 1,
                contributions: vec![contribution],
                model: VOICE_MODEL.to_string(),
            });
        }
        database.revision += 1;
        Ok(target)
    }

    pub fn revoke(
        &self,
        meeting_id: Uuid,
        speaker_id: Option<Uuid>,
        deleting_meeting: bool,
    ) -> Result<(), Failure> {
        let mut deleted = self.lock.lock();
        let mut database = self.profiles_inner()?;
        if deleting_meeting {
            database.deleted_meetings.insert(meeting_id);
            database.review_masks.remove(&meeting_id);
            deleted.insert(meeting_id);
        }
        if let Some(id) = speaker_id {
            // A direct name correction takes precedence over previous review
            // evidence for the same original label.
            if let Some(label) = database
                .profiles
                .iter()
                .flat_map(|p| &p.contributions)
                .find(|c| c.meeting_id == meeting_id && c.speaker_id == id)
                .and_then(|c| c.samples.first())
                .map(|s| s.speaker.clone())
            {
                for contribution in database
                    .profiles
                    .iter_mut()
                    .flat_map(|p| &mut p.contributions)
                {
                    if contribution.meeting_id == meeting_id
                        && contribution
                            .audio_revision
                            .starts_with(REVIEW_REVISION_PREFIX)
                    {
                        contribution.samples.retain(|s| s.speaker != label);
                    }
                }
                if let Some(masks) = database.review_masks.get_mut(&meeting_id) {
                    masks.retain(|m| m.label != label);
                }
            }
        }
        let is_target = |c: &Contribution| {
            c.meeting_id == meeting_id && speaker_id.is_none_or(|s| s == c.speaker_id)
        };
        for profile in &mut database.profiles {
            let before = profile.contributions.len();
            database.revoked_decision_ids.extend(
                profile
                    .contributions
                    .iter()
                    .filter(|c| is_target(c))
                    .map(|c| c.decision_id),
            );
            profile.contributions.retain(|c| !is_target(c));
            if before != profile.contributions.len() {
                profile.revision += 1;
            }
        }
        let empty: Vec<Uuid> = database
            .profiles
            .iter()
            .filter(|p| p.contributions.is_empty())
            .map(|p| p.id)
            .collect();
        database.profiles.retain(|p| !p.contributions.is_empty());
        database.forgotten_profiles.extend(empty);
        database.revision += 1;
        self.write(&database, PROFILES_FILE)
    }

    pub fn forget_profile(&self, id: Option<Uuid>) -> Result<(), Failure> {
        let _guard = self.lock.lock();
        let mut database = self.profiles_inner()?;
        let ids: Vec<Uuid> = match id {
            Some(id) => vec![id],
            None => database.profiles.iter().map(|p| p.id).collect(),
        };
        let mut revoked = Vec::new();
        for person in database.profiles.iter().filter(|p| ids.contains(&p.id)) {
            for c in &person.contributions {
                revoked.push(c.decision_id);
                if c.audio_revision.starts_with(REVIEW_REVISION_PREFIX) {
                    for name in person
                        .confirmed_names
                        .iter()
                        .chain(std::iter::once(&person.name))
                    {
                        revoked.extend(c.samples.iter().map(|sample| {
                            review_id(c.meeting_id, name, std::slice::from_ref(sample))
                        }));
                    }
                }
            }
        }
        database.revoked_decision_ids.extend(revoked);
        database.forgotten_profiles.extend(ids.iter().copied());
        database.profiles.retain(|p| !ids.contains(&p.id));
        database.revision += 1;
        self.write(&database, PROFILES_FILE)
    }

    pub fn rename_profile(&self, id: Uuid, name: &str) -> Result<(), Failure> {
        let _guard = self.lock.lock();
        let mut database = self.profiles_inner()?;
        let Some(name) = super::safe_name(name, &self.has_secret) else {
            return Err(Failure::Stale);
        };
        let Some(profile) = database.profiles.iter_mut().find(|p| p.id == id) else {
            return Err(Failure::Stale);
        };
        profile.name = name.clone();
        profile.confirmed_names.push(name);
        profile.revision += 1;
        consolidate_profiles(&mut database);
        database.revision += 1;
        self.write(&database, PROFILES_FILE)
    }

    pub(super) fn safe_name(&self, raw: &str) -> Option<String> {
        super::safe_name(raw, &self.has_secret)
    }
}

// Keep the existing authenticated file format. Compatible duplicate names are
// combined on read and committed atomically on the next profile write.
fn consolidate_profiles(database: &mut ProfileDatabase) {
    database
        .profiles
        .sort_by_key(|p| (super::name_key(&p.name), p.model.clone(), p.id));
    let mut merged: Vec<VoiceProfile> = Vec::new();
    for mut profile in std::mem::take(&mut database.profiles) {
        let key = super::name_key(&profile.name);
        if let Some(target) = merged.iter_mut().find(|p| {
            super::name_key(&p.name) == key
                && p.model == profile.model
                && !matches!((p.is_local_user, profile.is_local_user),
                    (Some(a), Some(b)) if a != b)
        }) {
            target.is_local_user = target.is_local_user.or(profile.is_local_user);
            target.confirmed_names.append(&mut profile.confirmed_names);
            target.confirmed_names.sort();
            target.confirmed_names.dedup();
            target.contributions.append(&mut profile.contributions);
            target
                .contributions
                .sort_by_key(|c| (c.confirmed_at, c.decision_id));
            let mut seen = BTreeSet::new();
            target.contributions.reverse();
            target
                .contributions
                .retain(|c| seen.insert((c.meeting_id, c.speaker_id)));
            target.contributions.reverse();
            let extra = target
                .contributions
                .len()
                .saturating_sub(MAXIMUM_CONTRIBUTIONS);
            target.contributions.drain(..extra);
            target.revision = target.revision.max(profile.revision).saturating_add(1);
            database.forgotten_profiles.insert(profile.id);
        } else {
            merged.push(profile);
        }
    }
    database.profiles = merged;
}

fn review_id(meeting: Uuid, name: &str, samples: &[VoiceSample]) -> Uuid {
    use sha2::{Digest, Sha256};
    let mut digest = Sha256::new();
    digest.update(b"voice-review-v1");
    digest.update(meeting.as_bytes());
    digest.update(super::name_key(name).as_bytes());
    for sample in samples {
        digest.update(sample.range.start.to_bits().to_le_bytes());
        digest.update(sample.range.end.to_bits().to_le_bytes());
    }
    let hash = digest.finalize();
    let mut id = [0; 16];
    id.copy_from_slice(&hash[..16]);
    Uuid::from_bytes(id)
}

fn contribution(
    meeting: &Meeting,
    assignment: &Assignment,
    decision_id: Uuid,
    confirmed_at: DateTime<Utc>,
    samples: &[VoiceSample],
) -> Contribution {
    Contribution {
        meeting_id: meeting.id,
        audio_revision: assignment.audio_revision.clone(),
        speaker_id: assignment.id,
        decision_id,
        confirmed_at,
        samples: samples.to_vec(),
        voiceprint: None,
    }
}
