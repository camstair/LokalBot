use super::*;
use crate::model::{
    AttributionMethod, AttributionSource, Meeting, Segment, SpeakerAttribution, SpeakerIdentity,
    Transcript,
};
use crate::{Library, LibraryPaths};

const KEY: [u8; 32] = [7; 32];

fn library() -> (tempfile::TempDir, Library) {
    let dir = tempfile::tempdir().unwrap();
    let library = Library::open(LibraryPaths::new(dir.path().to_path_buf())).unwrap();
    (dir, library)
}

fn memory(library: &Library) -> VoiceMemory {
    VoiceMemory::new(library.clone(), Box::new(|| Ok(KEY)), |text| {
        text.contains("sk-secret")
    })
}

fn meeting(library: &Library) -> Meeting {
    let mut meeting = library
        .create_meeting("Call", "Zoom", crate::time::now_seconds())
        .unwrap();
    meeting.ended_at = Some(crate::time::now_seconds());
    library.save_meeting(&meeting).unwrap();
    meeting
}

fn voice(axis: usize, seed: usize) -> Vec<f32> {
    let mut vector = vec![0f32; VOICE_DIMENSION];
    vector[axis] = 1.0;
    vector[(axis + 1 + seed) % VOICE_DIMENSION] = 0.05;
    vector
}

fn sample(
    speaker: &str,
    start: f64,
    axis: usize,
    seed: usize,
    source: AttributionSource,
) -> VoiceSample {
    VoiceSample {
        speaker: speaker.into(),
        range: TurnAnchor {
            start,
            end: start + 6.0,
        },
        vector: voice(axis, seed),
        source: Some(source),
        model: VOICE_MODEL.into(),
    }
}

fn call_samples(speaker: &str, axis: usize) -> Vec<VoiceSample> {
    (0..4)
        .map(|i| sample(speaker, i as f64 * 7.0, axis, i, AttributionSource::System))
        .collect()
}

fn segment(start: f64, end: f64, speaker: &str, source: AttributionSource) -> Segment {
    Segment {
        start,
        end,
        speaker: speaker.into(),
        text: "words said here".into(),
        confidence: None,
        timing_precision: None,
        attribution: Some(SpeakerAttribution {
            source,
            identity: if source == AttributionSource::System {
                SpeakerIdentity::Other
            } else {
                SpeakerIdentity::Unresolved
            },
            method: AttributionMethod::Diarization,
        }),
    }
}

fn call_transcript(speaker: &str) -> Transcript {
    Transcript {
        segments: (0..4)
            .map(|i| {
                let start = i as f64 * 7.0;
                segment(start, start + 6.0, speaker, AttributionSource::System)
            })
            .collect(),
        engine: "test".into(),
        ..Default::default()
    }
}

fn evidence(samples: Vec<VoiceSample>) -> MicrophoneEvidence {
    MicrophoneEvidence {
        samples,
        counts: Default::default(),
    }
}

fn process(
    memory: &VoiceMemory,
    meeting: &Meeting,
    transcript: &Transcript,
    samples: Vec<VoiceSample>,
) -> Transcript {
    let turns: Vec<AudioTurn> = transcript
        .segments
        .iter()
        .map(|s| AudioTurn {
            speaker: s.speaker.clone(),
            range: TurnAnchor {
                start: s.start,
                end: s.end,
            },
            source: Some(AttributionSource::System),
        })
        .collect();
    memory
        .process(ProcessRequest {
            transcript,
            meeting,
            turns: &turns,
            evidence: evidence(samples),
            mic: None,
            system: None,
            previous: None,
            name_automatically: true,
        })
        .unwrap()
}

#[test]
fn reads_the_macs_state_and_profile_json() {
    let state: IdentityState = serde_json::from_str(
        r#"{"schemaVersion":1,"meetingID":"6F9619FF-8B86-D011-B42D-00C04FC964FF","revision":3,
        "evidenceRevision":1,"audioRevision":"mic:aa|system:bb","transcriptSignature":"ff",
        "timeline":[{"speaker":"them 1","range":{"start":1.5,"end":4.5},"source":"system"}],
        "assignments":[{"id":"7F9619FF-8B86-D011-B42D-00C04FC964FF","label":"them 1","name":"Ana",
        "origin":"profileAutomatic","audioRevision":"mic:aa|system:bb","anchors":[{"start":1.5,"end":4.5}],
        "suppressedNames":["marko"],"automaticDisabled":false,
        "match":{"name":"Ana","participantReference":"X","tier":"automatic","source":"profile",
        "supportSeconds":20.5,"independentTurns":4,"supportFraction":0.8,"contradictionSeconds":0,
        "evidence":[{"start":1.5,"end":4.5}],"profileID":"8F9619FF-8B86-D011-B42D-00C04FC964FF",
        "profileRevision":2,"policyVersion":"call-voiceprint-1"},"isLocalUser":false,"source":"system"}],
        "decisions":[{"id":"9F9619FF-8B86-D011-B42D-00C04FC964FF","speakerID":"7F9619FF-8B86-D011-B42D-00C04FC964FF",
        "action":"confirmOther","sourceRevision":"mic:aa|system:bb","name":"Ana","confirmedAt":800000000.5}],
        "suggestions":{"them 1":[]},"analyzedAt":800000000,"voiceSamples":[{"speaker":"them 1",
        "range":{"start":1.5,"end":4.5},"vector":[0.1,0.2],"source":"system",
        "model":"FluidAudio-0.15.8-87a39df/pyannote-community-1/embedding256/16k-mono-v1"}],
        "microphoneSampleDiagnostics":{"quietReference":2},"callVoicesAnalyzed":1}"#,
    )
    .unwrap();
    assert_eq!(state.assignments[0].origin, Origin::ProfileAutomatic);
    assert_eq!(state.decisions[0].action, DecisionAction::ConfirmOther);
    assert_eq!(
        state.assignments[0].matched.as_ref().unwrap().tier,
        MatchTier::Automatic
    );
    assert_eq!(state.call_voices_analyzed, Some(1));

    let database: ProfileDatabase = serde_json::from_str(
        r#"{"schemaVersion":1,"revision":2,"profiles":[{"id":"8F9619FF-8B86-D011-B42D-00C04FC964FF",
        "name":"Ana","confirmedNames":["Ana"],"revision":1,"contributions":[],
        "model":"FluidAudio-0.15.8-87a39df/pyannote-community-1/embedding256/16k-mono-v1"}],
        "forgottenProfiles":["AF9619FF-8B86-D011-B42D-00C04FC964FF"],"deletedMeetings":[],"revokedDecisionIDs":[]}"#,
    )
    .unwrap();
    let json = serde_json::to_value(&database).unwrap();
    assert_eq!(
        json["forgottenProfiles"][0],
        "AF9619FF-8B86-D011-B42D-00C04FC964FF"
    );
    assert_eq!(json["profiles"][0]["confirmedNames"][0], "Ana");
    let written = serde_json::to_value(IdentityState::new(uuid::Uuid::nil())).unwrap();
    for key in [
        "schemaVersion",
        "meetingID",
        "revision",
        "evidenceRevision",
        "audioRevision",
        "timeline",
        "assignments",
        "decisions",
        "suggestions",
        "analyzedAt",
        "voiceSamples",
    ] {
        assert!(written.get(key).is_some(), "{key}");
    }
    let assignment =
        serde_json::to_value(Assignment::new("them", Origin::Legacy, "r", Vec::new())).unwrap();
    for key in [
        "id",
        "label",
        "origin",
        "audioRevision",
        "anchors",
        "suppressedNames",
        "automaticDisabled",
    ] {
        assert!(assignment.get(key).is_some(), "{key}");
    }
}

#[test]
fn sealed_files_use_the_macs_layout_and_a_foreign_key_is_never_overwritten() {
    let (dir, library) = library();
    let meeting = meeting(&library);
    let store = Store::new(dir.path().to_path_buf(), KEY, |_| false);
    let state = IdentityState::new(meeting.id);
    store.commit(state, &meeting, 0, None, None).unwrap();
    let path = library
        .meeting_dir(&meeting)
        .join(EVIDENCE_FOLDER)
        .join(IDENTITY_FILE);
    let sealed = std::fs::read(&path).unwrap();

    use aes_gcm::aead::{Aead as _, KeyInit as _, Payload};
    let cipher = aes_gcm::Aes256Gcm::new(aes_gcm::Key::<aes_gcm::Aes256Gcm>::from_slice(&KEY));
    let (nonce, body) = sealed.split_at(12);
    let aad = format!(
        "/{}/speaker-evidence/identity.sealed",
        meeting.relative_path
    );
    let clear = cipher
        .decrypt(
            aes_gcm::Nonce::from_slice(nonce),
            Payload {
                msg: body,
                aad: aad.as_bytes(),
            },
        )
        .unwrap();
    let json: serde_json::Value = serde_json::from_slice(&clear).unwrap();
    assert_eq!(json["revision"], 1);

    let foreign = Store::new(dir.path().to_path_buf(), [9; 32], |_| false);
    assert!(matches!(foreign.state(&meeting), Err(Failure::Corrupt)));
    let before = std::fs::read(&path).unwrap();
    let mut proposed = IdentityState::new(meeting.id);
    proposed.revision = 9;
    assert!(foreign.commit(proposed, &meeting, 1, None, None).is_err());
    assert_eq!(std::fs::read(&path).unwrap(), before);

    let profiles = dir.path().join(PROFILES_FILE);
    store.forget_profile(None).unwrap();
    let before = std::fs::read(&profiles).unwrap();
    assert!(foreign.forget_profile(None).is_err());
    assert!(foreign.revoke(meeting.id, None, true).is_err());
    assert_eq!(std::fs::read(&profiles).unwrap(), before);
}

#[test]
fn an_unavailable_key_touches_nothing() {
    let (dir, library) = library();
    let meeting = meeting(&library);
    let memory = VoiceMemory::new(
        library.clone(),
        Box::new(|| Err("no store".to_string())),
        |_| false,
    );
    assert!(matches!(
        memory.state(&meeting),
        Err(Failure::KeyUnavailable(_))
    ));
    let transcript = call_transcript("them 1");
    assert!(
        memory
            .choose(
                &Choice::new("them 1", Some("Ana".into()), DecisionAction::Assign),
                &meeting,
                &transcript,
            )
            .is_err()
    );
    assert!(!dir.path().join(PROFILES_FILE).exists());
    assert!(!library.meeting_dir(&meeting).join(EVIDENCE_FOLDER).exists());
}

#[test]
fn naming_teaches_a_voice_and_a_later_meeting_is_named_with_undo() {
    let (_dir, library) = library();
    let memory = memory(&library);
    let first = meeting(&library);
    let transcript = call_transcript("them 1");
    let saved = process(&memory, &first, &transcript, call_samples("them 1", 3));
    assert!(saved.speaker_aliases.is_empty(), "nobody is known yet");

    let named = memory
        .choose(
            &Choice::new(
                "them 1",
                Some("Ana Petrović".into()),
                DecisionAction::Assign,
            ),
            &first,
            &saved,
        )
        .unwrap();
    assert_eq!(named.speaker_aliases["them 1"], "Ana Petrović");
    let people = memory.profiles().unwrap();
    assert_eq!(people.len(), 1);
    assert_eq!(people[0].name, "Ana Petrović");
    assert_eq!(people[0].model, VOICE_MODEL);
    assert_eq!(
        people[0].contributions[0].samples.len(),
        4,
        "all independent chunks"
    );
    assert!(people[0].contributions[0].voiceprint.is_none());

    let second = meeting(&library);
    let later = call_transcript("them 2");
    let named_later = process(&memory, &second, &later, call_samples("them 2", 3));
    assert_eq!(named_later.speaker_aliases["them 2"], "Ana Petrović");
    let state = memory.state(&second).unwrap();
    assert_eq!(
        state.assignment("them 2").unwrap().origin,
        Origin::ProfileAutomatic
    );
    assert_eq!(
        memory.profiles().unwrap()[0].contributions.len(),
        1,
        "automatic names never train"
    );

    let undone = memory
        .choose(
            &Choice::new("them 2", Some("Ana Petrović".into()), DecisionAction::Undo),
            &second,
            &named_later,
        )
        .unwrap();
    assert!(!undone.speaker_aliases.contains_key("them 2"));
    let state = memory.state(&second).unwrap();
    let assignment = state.assignment("them 2").unwrap();
    assert!(assignment.automatic_disabled);
    assert!(
        assignment
            .suppressed_names
            .contains(&name_key("Ana Petrović"))
    );
    let again = process(&memory, &second, &undone, call_samples("them 2", 3));
    assert!(
        !again.speaker_aliases.contains_key("them 2"),
        "the undo holds"
    );
}

#[test]
fn a_different_voice_is_not_named_and_a_correction_revokes_the_old_contribution() {
    let (_dir, library) = library();
    let memory = memory(&library);
    let first = meeting(&library);
    let saved = process(
        &memory,
        &first,
        &call_transcript("them 1"),
        call_samples("them 1", 3),
    );
    let named = memory
        .choose(
            &Choice::new("them 1", Some("Ana".into()), DecisionAction::Assign),
            &first,
            &saved,
        )
        .unwrap();

    let other = meeting(&library);
    let stranger = process(
        &memory,
        &other,
        &call_transcript("them 1"),
        call_samples("them 1", 90),
    );
    assert!(stranger.speaker_aliases.is_empty());

    let corrected = memory
        .choose(
            &Choice::new("them 1", Some("Marko".into()), DecisionAction::Assign),
            &first,
            &named,
        )
        .unwrap();
    assert_eq!(corrected.speaker_aliases["them 1"], "Marko");
    let people = memory.profiles().unwrap();
    assert_eq!(
        people.len(),
        1,
        "the old contribution left with its only profile"
    );
    assert_eq!(people[0].name, "Marko");
    let database = memory.store().unwrap().profiles().unwrap();
    assert_eq!(database.forgotten_profiles.len(), 1);
    assert_eq!(database.revoked_decision_ids.len(), 1);
}

#[test]
fn profiles_of_another_voice_model_are_never_compared_or_added_to() {
    let mut mac_sample = sample("them 1", 0.0, 3, 0, AttributionSource::System);
    mac_sample.model =
        "FluidAudio-0.15.8-87a39df/pyannote-community-1/embedding256/16k-mono-v1".into();
    let mac = VoiceProfile {
        id: uuid::Uuid::new_v4(),
        name: "Ana".into(),
        is_local_user: None,
        confirmed_names: vec!["Ana".into()],
        revision: 1,
        contributions: vec![Contribution {
            meeting_id: uuid::Uuid::new_v4(),
            audio_revision: "r".into(),
            speaker_id: uuid::Uuid::new_v4(),
            decision_id: uuid::Uuid::new_v4(),
            confirmed_at: chrono::Utc::now(),
            samples: vec![mac_sample.clone()],
            voiceprint: Some(voice(3, 0)),
        }],
        model: mac_sample.model.clone(),
    };
    let ours = call_samples("them 1", 3);
    assert!(matches(&ours, std::slice::from_ref(&mac)).is_empty());
    assert_eq!(same_person("Ana", &ours, std::slice::from_ref(&mac)), None);
    assert!(eligible(&[mac_sample], &[], "them 1").is_empty());
}

#[test]
fn saved_meetings_only_get_suggestions_until_a_person_applies_them() {
    let (_dir, library) = library();
    let memory = memory(&library);
    let first = meeting(&library);
    let saved = process(
        &memory,
        &first,
        &call_transcript("them 1"),
        call_samples("them 1", 3),
    );
    memory
        .choose(
            &Choice::new("them 1", Some("Ana".into()), DecisionAction::Assign),
            &first,
            &saved,
        )
        .unwrap();

    let second = meeting(&library);
    let transcript = call_transcript("them 1");
    let turns: Vec<AudioTurn> = transcript
        .segments
        .iter()
        .map(|s| AudioTurn {
            speaker: s.speaker.clone(),
            range: TurnAnchor {
                start: s.start,
                end: s.end,
            },
            source: Some(AttributionSource::System),
        })
        .collect();
    let result = memory
        .process(ProcessRequest {
            transcript: &transcript,
            meeting: &second,
            turns: &turns,
            evidence: evidence(call_samples("them 1", 3)),
            mic: None,
            system: None,
            previous: None,
            name_automatically: false,
        })
        .unwrap();
    assert!(
        result.speaker_aliases.is_empty(),
        "a saved transcript is never renamed"
    );
    let state = memory.state(&second).unwrap();
    let recognized = recognized_speakers(Some(&state), &result);
    assert_eq!(recognized.len(), 1);
    assert_eq!(recognized[0].1.name, "Ana");
}

#[test]
fn deleting_a_meeting_revokes_its_contributions() {
    let (_dir, library) = library();
    let memory = memory(&library);
    let first = meeting(&library);
    let saved = process(
        &memory,
        &first,
        &call_transcript("them 1"),
        call_samples("them 1", 3),
    );
    memory
        .choose(
            &Choice::new("them 1", Some("Ana".into()), DecisionAction::Assign),
            &first,
            &saved,
        )
        .unwrap();
    assert_eq!(memory.profiles().unwrap().len(), 1);
    memory.prepare_deletion(&first).unwrap();
    assert!(memory.profiles().unwrap().is_empty());
    let database = memory.store().unwrap().profiles().unwrap();
    assert!(database.deleted_meetings.contains(&first.id));
}

#[test]
fn the_sample_meeting_is_never_remembered_or_matched() {
    let (_dir, library) = library();
    let memory = memory(&library);
    let mut sample_meeting = meeting(&library);
    sample_meeting.sample_id = Some("orders-api/en".into());
    library.save_meeting(&sample_meeting).unwrap();
    let saved = process(
        &memory,
        &sample_meeting,
        &call_transcript("them 1"),
        call_samples("them 1", 3),
    );
    assert!(
        memory
            .state(&sample_meeting)
            .unwrap()
            .voice_samples
            .is_empty()
    );
    memory
        .choose(
            &Choice::new("them 1", Some("Ana".into()), DecisionAction::Assign),
            &sample_meeting,
            &saved,
        )
        .unwrap();
    assert!(memory.profiles().unwrap().is_empty());
}

#[test]
fn evidence_expires_but_names_stay() {
    let (_dir, library) = library();
    let memory = memory(&library);
    let first = meeting(&library);
    let saved = process(
        &memory,
        &first,
        &call_transcript("them 1"),
        call_samples("them 1", 3),
    );
    memory
        .choose(
            &Choice::new("them 1", Some("Ana".into()), DecisionAction::Assign),
            &first,
            &saved,
        )
        .unwrap();
    assert!(!memory.state(&first).unwrap().voice_samples.is_empty());
    memory.expire(
        std::slice::from_ref(&first),
        7,
        chrono::Utc::now() + chrono::Duration::days(8),
    );
    let state = memory.state(&first).unwrap();
    assert!(state.voice_samples.is_empty());
    assert!(state.suggestions.is_empty());
    assert_eq!(state.evidence_revision, 1);
    assert_eq!(
        state.assignment("them 1").unwrap().name.as_deref(),
        Some("Ana")
    );
    assert_eq!(
        memory.profiles().unwrap().len(),
        1,
        "profiles outlive evidence"
    );
}

#[test]
fn enrollment_can_keep_two_confirmed_turns_without_matching() {
    let (_dir, library) = library();
    let memory = memory(&library);
    let first = meeting(&library);
    let transcript = Transcript {
        segments: (0..2)
            .map(|i| {
                segment(
                    i as f64 * 7.0,
                    i as f64 * 7.0 + 6.0,
                    "them 1",
                    AttributionSource::System,
                )
            })
            .collect(),
        engine: "test".into(),
        ..Default::default()
    };
    let saved = process(
        &memory,
        &first,
        &transcript,
        call_samples("them 1", 3).into_iter().take(2).collect(),
    );
    memory
        .choose(
            &Choice::new("them 1", Some("Ana".into()), DecisionAction::Assign),
            &first,
            &saved,
        )
        .unwrap();
    let profiles = memory.profiles().unwrap();
    assert_eq!(profiles[0].contributions[0].samples.len(), 2);
    assert!(matches(&call_samples("them 2", 3), &profiles).is_empty());
}

#[test]
fn matching_rules_follow_the_mac() {
    assert!(can_enroll(&call_samples("them 1", 3)));
    let mut mixed = call_samples("them 1", 3);
    mixed[1].vector = voice(50, 0);
    mixed[2].vector = voice(90, 0);
    assert!(
        !can_enroll(&mixed),
        "a mixed label fails the consistency check"
    );
    assert!(can_enroll(&[
        sample("local 1", 0.0, 4, 0, AttributionSource::Microphone),
        sample("local 1", 7.0, 4, 1, AttributionSource::Microphone),
        sample("local 1", 14.0, 4, 2, AttributionSource::Microphone),
    ]));
    assert_eq!(name_key("  Ana PETROVIĆ "), "ana petrovic");
    let secret = |text: &str| text.contains("sk-secret");
    assert_eq!(
        safe_name(" Ana   Marija ", &secret).as_deref(),
        Some("Ana Marija")
    );
    for bad in [
        "a",
        "you",
        "Everyone",
        "ana@example.com",
        "http://x",
        "my sk-secret",
    ] {
        assert_eq!(safe_name(bad, &secret), None, "{bad}");
    }
}

#[test]
fn a_merge_of_different_people_does_not_inherit_a_name() {
    let mut ana = Assignment::new(
        "them 1",
        Origin::UserConfirmed,
        "rev",
        vec![TurnAnchor {
            start: 0.0,
            end: 10.0,
        }],
    );
    ana.name = Some("Ana".into());
    ana.source = Some(AttributionSource::System);
    let mut marko = Assignment::new(
        "them 2",
        Origin::UserConfirmed,
        "rev",
        vec![TurnAnchor {
            start: 10.0,
            end: 20.0,
        }],
    );
    marko.name = Some("Marko".into());
    marko.source = Some(AttributionSource::System);
    let turn = |speaker: &str, start: f64, end: f64| AudioTurn {
        speaker: speaker.into(),
        range: TurnAnchor { start, end },
        source: Some(AttributionSource::System),
    };
    let previous = [ana, marko];
    let merged = remap(&previous, &[turn("them 1", 0.0, 20.0)], "rev");
    assert!(merged.is_empty());
    let split = remap(
        &previous,
        &[turn("them 3", 0.0, 5.0), turn("them 4", 5.0, 10.0)],
        "rev",
    );
    assert_eq!(split.len(), 2, "a clean split inherits");
    assert!(remap(&previous, &[turn("them 1", 0.0, 10.0)], "other revision").is_empty());
}

#[test]
fn signatures_format_times_like_swift() {
    let transcript = Transcript {
        segments: vec![segment(0.00001, 1.0, "Them 1", AttributionSource::System)],
        ..Default::default()
    };
    use sha2::{Digest as _, Sha256};
    assert_eq!(
        transcript_signature(&transcript),
        hex::encode(Sha256::digest("1e-05|1.0|them 1".as_bytes()))
    );
}

#[test]
fn microphone_samples_need_a_quiet_call_track() {
    let transcript = Transcript {
        segments: vec![segment(0.0, 6.0, "local 1", AttributionSource::Microphone)],
        ..Default::default()
    };
    let samples = vec![sample("local 1", 0.0, 3, 0, AttributionSource::Microphone)];
    let mut quiet = |start: f64, end: f64| Some(vec![0f32; ((end - start) * 16_000.0) as usize]);
    let kept = select_microphone_samples(
        &samples,
        &transcript,
        &[],
        true,
        &TrackClock::SharedTimeline,
        &mut quiet,
    );
    assert_eq!(kept.samples.len(), 1);
    assert_eq!(kept.counts["quietReference"], 1);

    let mut loud = |start: f64, end: f64| Some(vec![0.1f32; ((end - start) * 16_000.0) as usize]);
    let dropped = select_microphone_samples(
        &samples,
        &transcript,
        &[],
        true,
        &TrackClock::SharedTimeline,
        &mut loud,
    );
    assert!(dropped.samples.is_empty());
    assert_eq!(dropped.counts["remoteAudioOrMissingSamples"], 1);

    let mut never = |_: f64, _: f64| None;
    let unknown = select_microphone_samples(
        &samples,
        &transcript,
        &[],
        true,
        &TrackClock::Unknown,
        &mut never,
    );
    assert_eq!(unknown.counts["missingClockOrReference"], 1);
    let alone = select_microphone_samples(
        &samples,
        &transcript,
        &[],
        false,
        &TrackClock::Unknown,
        &mut never,
    );
    assert_eq!(alone.counts["microphoneOnly"], 1);
}

#[test]
fn reads_the_macs_timing_file() {
    let timing: RecordingAudioTiming = serde_json::from_str(
        r#"{"version":2,"microphone":[{"hostStart":100,"hostEnd":110,"startFrame":0,"endFrame":160000,"sampleRate":16000,"generation":0}],
        "system":[{"hostStart":100.5,"hostEnd":110,"startFrame":0,"endFrame":152000,"sampleRate":16000,"generation":0}],"timelineOriginHostTime":99.5}"#,
    )
    .unwrap();
    let range = timing.reference_range(1.0, 2.0).unwrap();
    assert!((range.start - 0.5).abs() < 1e-6 && (range.end - 1.5).abs() < 1e-6);
    assert_eq!(
        timing.reference_range(0.0, 1.0),
        None,
        "no system audio yet"
    );
    assert_eq!(timing.next_boundary(0.0), Some(0.5));
}

#[test]
fn a_removed_meetings_voice_leaves_when_it_can_be_opened_again() {
    let (_dir, library) = library();
    let memory = memory(&library);
    let first = meeting(&library);
    let second = meeting(&library);
    for (meeting, axis) in [(&first, 3), (&second, 9)] {
        let saved = process(
            &memory,
            meeting,
            &call_transcript("them 1"),
            call_samples("them 1", axis),
        );
        memory
            .choose(
                &Choice::new(
                    "them 1",
                    Some(format!("Person {axis}")),
                    DecisionAction::Assign,
                ),
                meeting,
                &saved,
            )
            .unwrap();
    }
    assert_eq!(memory.profiles().unwrap().len(), 2);
    memory.revoke_removed_meetings(std::slice::from_ref(&second));
    let people = memory.profiles().unwrap();
    assert_eq!(people.len(), 1);
    assert_eq!(people[0].name, "Person 9");
    assert!(
        memory
            .store()
            .unwrap()
            .profiles()
            .unwrap()
            .deleted_meetings
            .contains(&first.id)
    );
}

#[test]
fn notices_belong_to_the_meeting_they_came_from() {
    let (_dir, library) = library();
    let memory = memory(&library);
    let (first, second) = (meeting(&library), meeting(&library));
    memory.note_unavailable(first.id, &Failure::Corrupt);
    assert!(memory.notice_for(first.id).is_some());
    assert!(memory.notice_for(second.id).is_none());
}

#[test]
fn suggesting_only_leaves_names_to_a_person_and_a_strong_match_is_recognized() {
    let (_dir, library) = library();
    let memory = memory(&library);
    let first = meeting(&library);
    let saved = process(
        &memory,
        &first,
        &call_transcript("them 1"),
        call_samples("them 1", 3),
    );
    memory
        .choose(
            &Choice::new("them 1", Some("Ana".into()), DecisionAction::Assign),
            &first,
            &saved,
        )
        .unwrap();
    let second = meeting(&library);
    let transcript = call_transcript("them 1");
    let turns: Vec<AudioTurn> = transcript
        .segments
        .iter()
        .map(|s| AudioTurn {
            speaker: s.speaker.clone(),
            range: TurnAnchor {
                start: s.start,
                end: s.end,
            },
            source: Some(AttributionSource::System),
        })
        .collect();
    let named = memory
        .process(ProcessRequest {
            transcript: &transcript,
            meeting: &second,
            turns: &turns,
            evidence: evidence(call_samples("them 1", 3)),
            mic: None,
            system: None,
            previous: None,
            name_automatically: false,
        })
        .unwrap();
    assert!(named.speaker_aliases.is_empty());
    let state = memory.state(&second).unwrap();
    let assignment = state.assignment("them 1").unwrap();
    assert_eq!(assignment.name, None);
    assert_eq!(assignment.origin, Origin::CalendarAutomatic);
    let recognized = recognized_speakers(Some(&state), &named);
    assert_eq!(recognized[0].1.name, "Ana");
    let applied = memory
        .choose(
            &Choice::new("them 1", Some("Ana".into()), DecisionAction::Assign),
            &second,
            &named,
        )
        .unwrap();
    assert_eq!(applied.speaker_aliases["them 1"], "Ana");
    assert_eq!(memory.profiles().unwrap()[0].contributions.len(), 2);
}

#[test]
fn sparse_confirmed_labels_pool_and_the_holdout_excludes_its_own_clips() {
    let (_dir, library) = library();
    let memory = memory(&library);
    let mut meetings = Vec::new();
    for name in ["Ada Lane", "  ADA   LANE ", "Ada Lane", "Ada Lane"] {
        let meeting = meeting(&library);
        let transcript = call_transcript("them 1");
        let saved = process(
            &memory,
            &meeting,
            &transcript,
            call_samples("them 1", 5)[..1].to_vec(),
        );
        memory
            .choose(
                &Choice::new("them 1", Some(name.into()), DecisionAction::Assign),
                &meeting,
                &saved,
            )
            .unwrap();
        meetings.push(meeting);
    }
    let people = memory.profiles().unwrap();
    assert_eq!(people.len(), 1);
    assert_eq!(people[0].contributions.len(), 4);
    let train = profiles_without_meeting(&people, meetings[0].id);
    assert_eq!(train[0].contributions.len(), 3);
    assert!(
        train[0]
            .contributions
            .iter()
            .all(|c| c.meeting_id != meetings[0].id)
    );
    assert!(
        matches(&call_samples("them 2", 5), &train)
            .iter()
            .any(|m| m.tier == MatchTier::Automatic)
    );

    let fold = evaluate(
        &memory.state(&meetings[0]).unwrap(),
        &people,
        Some("Ada Lane"),
    );
    assert_eq!(fold.target_labels, 1);
    assert_eq!(
        fold.target_correct, 0,
        "one query clip must abstain at the automatic tier"
    );
    assert_eq!(fold.abstained, 1);
}

#[test]
fn review_masks_an_old_label_and_clearing_restores_its_samples() {
    let (_dir, library) = library();
    let memory = memory(&library);
    let meeting = meeting(&library);
    let transcript = call_transcript("them 1");
    let saved = process(&memory, &meeting, &transcript, call_samples("them 1", 3));
    memory
        .choose(
            &Choice::new("them 1", Some("Ada Lane".into()), DecisionAction::Assign),
            &meeting,
            &saved,
        )
        .unwrap();
    let store = memory.store().unwrap();
    let state = store.state(&meeting).unwrap();
    let clipped = ReviewedTurn {
        label: "them 1".into(),
        range: TurnAnchor {
            start: 2.0,
            end: 3.0,
        },
        name: "Bea Lane".into(),
    };
    assert_eq!(
        store
            .replace_review(&meeting, state.revision, &[clipped])
            .unwrap(),
        0
    );
    assert_eq!(
        store.profiles().unwrap().profiles[0].contributions[0]
            .samples
            .len(),
        3
    );
    store.replace_review(&meeting, state.revision, &[]).unwrap();
    assert_eq!(
        store.profiles().unwrap().profiles[0].contributions[0]
            .samples
            .len(),
        4
    );
}

#[test]
fn pooled_voice_rejects_an_outlier_and_abstains_on_an_even_split() {
    let (_dir, library) = library();
    let memory = memory(&library);
    for axis in [3, 3, 9, 9] {
        let meeting = meeting(&library);
        let transcript = call_transcript("them 1");
        let saved = process(&memory, &meeting, &transcript, call_samples("them 1", axis));
        memory
            .choose(
                &Choice::new("them 1", Some("Ada Lane".into()), DecisionAction::Assign),
                &meeting,
                &saved,
            )
            .unwrap();
    }
    let p = memory.profiles().unwrap();
    assert_eq!(p.len(), 1);
    assert!(matches(&call_samples("them 2", 3), &p).is_empty());
    assert!(matches(&call_samples("them 2", 9), &p).is_empty());
    let mut p = p;
    p[0].contributions.pop();
    assert!(
        matches(&call_samples("them 2", 3), &p)
            .iter()
            .any(|m| m.tier == MatchTier::Automatic)
    );
    assert!(matches(&call_samples("them 2", 9), &p).is_empty());
}

fn diagnostic_profile(
    name: &str,
    meeting_id: uuid::Uuid,
    axis: usize,
    count: usize,
) -> VoiceProfile {
    VoiceProfile {
        id: uuid::Uuid::new_v4(),
        name: name.into(),
        is_local_user: None,
        confirmed_names: vec![name.into()],
        revision: 1,
        contributions: vec![Contribution {
            meeting_id,
            audio_revision: "synthetic-revision".into(),
            speaker_id: uuid::Uuid::new_v4(),
            decision_id: uuid::Uuid::new_v4(),
            confirmed_at: chrono::Utc::now(),
            samples: call_samples("them 1", axis)[..count].to_vec(),
            voiceprint: None,
        }],
        model: VOICE_MODEL.into(),
    }
}

fn diagnostic_state(
    meeting_id: uuid::Uuid,
    name: &str,
    samples: Vec<VoiceSample>,
) -> IdentityState {
    let mut state = IdentityState::new(meeting_id);
    state.timeline = call_samples("them 1", 3)
        .into_iter()
        .map(|sample| AudioTurn {
            speaker: sample.speaker,
            range: sample.range,
            source: sample.source,
        })
        .collect();
    state.voice_samples = samples;
    let mut assignment = Assignment::new(
        "them 1",
        Origin::UserConfirmed,
        "synthetic-revision",
        vec![],
    );
    assignment.name = Some(name.into());
    state.assignments.push(assignment);
    state
}

#[test]
fn diagnostic_holdout_excludes_its_only_profile() {
    let held = uuid::Uuid::new_v4();
    let name = "Fixture held-only";
    let state = diagnostic_state(held, name, call_samples("them 1", 3));
    let fold = evaluate_diagnostics(&state, &[diagnostic_profile(name, held, 3, 4)], Some(name));
    assert_eq!((fold.unseen_person_labels, fold.abstained), (1, 1));
    let d = fold.diagnostics.unwrap();
    assert_eq!((d.training_profile_rows, d.usable_models), (0, 0));
    assert_eq!(
        (d.reference_labels_with_model, d.target_labels_with_model),
        (0, 0)
    );
    assert_eq!(d.first_gate.no_models, 1);
    assert_eq!(d.top_suggestion_missing, 1);
}

#[test]
fn diagnostic_two_clips_can_suggest_but_not_auto() {
    let name = "Fixture matched";
    let state = diagnostic_state(
        uuid::Uuid::new_v4(),
        name,
        call_samples("them 1", 3)[..2].to_vec(),
    );
    let fold = evaluate_diagnostics(
        &state,
        &[diagnostic_profile(name, uuid::Uuid::new_v4(), 3, 4)],
        Some(name),
    );
    assert_eq!((fold.correct, fold.abstained), (0, 1));
    let d = fold.diagnostics.unwrap();
    assert_eq!((d.training_profile_rows, d.usable_models), (1, 1));
    assert_eq!(
        (d.reference_labels_with_model, d.target_labels_with_model),
        (1, 1)
    );
    assert_eq!((d.query_clips_two, d.query_seconds_under_fifteen), (1, 1));
    assert_eq!(d.first_gate.too_few_for_automatic, 1);
    assert_eq!((d.top_suggestion_correct, d.top_suggestion_missing), (1, 0));
    assert_eq!(
        (
            d.target_top_suggestion_correct,
            d.target_top_suggestion_correct_turns
        ),
        (1, 4)
    );
}

#[test]
fn diagnostic_three_clean_clips_match_and_keep_legacy_report_identical() {
    let name = "Fixture correct";
    let state = diagnostic_state(
        uuid::Uuid::new_v4(),
        name,
        call_samples("them 1", 3)[..3].to_vec(),
    );
    let profiles = vec![
        diagnostic_profile(name, uuid::Uuid::new_v4(), 3, 4),
        diagnostic_profile("Fixture competitor", uuid::Uuid::new_v4(), 30, 4),
    ];
    let before = state.clone();
    let fold = evaluate_diagnostics(&state, &profiles, Some(name));
    assert_eq!(
        (fold.correct, fold.target_correct, fold.abstained),
        (1, 1, 0)
    );
    let d = fold.diagnostics.as_ref().unwrap();
    assert_eq!(
        (
            d.usable_models,
            d.first_gate.automatic,
            d.top_suggestion_correct
        ),
        (2, 1, 1)
    );
    assert_eq!(
        (d.query_clips_three_or_more, d.query_seconds_fifteen_or_more),
        (1, 1)
    );
    let raw = serde_json::to_string(&fold).unwrap();
    for private in [
        name,
        "Fixture competitor",
        "them 1",
        "synthetic-revision",
        "vector",
        "embedding",
        "transcript",
    ] {
        assert!(!raw.contains(private), "{private}");
    }
    let mut detailed = serde_json::to_value(fold).unwrap();
    detailed.as_object_mut().unwrap().remove("diagnostics");
    let ordinary = serde_json::to_value(evaluate(&state, &profiles, Some(name))).unwrap();
    assert!(ordinary.get("diagnostics").is_none());
    assert_eq!(detailed, ordinary);
    assert_eq!(state, before);
}

#[test]
fn diagnostic_row_is_not_a_usable_model_and_missing_reference_is_counted() {
    let name = "Fixture sparse";
    let state = diagnostic_state(uuid::Uuid::new_v4(), name, call_samples("them 1", 3));
    let fold = evaluate_diagnostics(
        &state,
        &[diagnostic_profile(name, uuid::Uuid::new_v4(), 3, 2)],
        Some(name),
    );
    assert_eq!(
        (
            fold.unseen_person_labels,
            fold.no_sample_labels,
            fold.abstained
        ),
        (0, 0, 1)
    );
    let d = fold.diagnostics.unwrap();
    assert_eq!(
        (
            d.training_profile_rows,
            d.usable_models,
            d.reference_labels_with_model
        ),
        (1, 0, 0)
    );
    assert_eq!(d.first_gate.no_models, 1);

    let negative = diagnostic_state(
        uuid::Uuid::new_v4(),
        "Fixture unknown",
        call_samples("them 1", 30),
    );
    let fold = evaluate_diagnostics(
        &negative,
        &[diagnostic_profile(name, uuid::Uuid::new_v4(), 3, 4)],
        Some(name),
    );
    assert_eq!(
        (
            fold.unseen_person_labels,
            fold.other_reference_labels,
            fold.false_target
        ),
        (1, 1, 0)
    );
    let d = fold.diagnostics.unwrap();
    assert_eq!(
        (d.usable_models, d.other_reference_labels_with_model),
        (1, 0)
    );
    assert_eq!(
        (
            d.first_gate.below_suggestion_score,
            d.top_suggestion_missing
        ),
        (1, 1)
    );
}

#[test]
fn diagnostic_gates_explain_each_first_failure_without_names() {
    use matcher::{CallGate, CallModels};
    let model = diagnostic_profile("Fixture match", uuid::Uuid::new_v4(), 3, 4);
    let profiles = vec![model.clone()];
    let models = CallModels::new(&profiles);
    let base = call_samples("them 1", 3);
    assert_eq!(models.identify_with_gate(&[]).1, CallGate::NoSamples);
    assert_eq!(
        models.identify_with_gate(&base[..1]).1,
        CallGate::TooFewForSuggestion
    );
    let mut inconsistent = base[..2].to_vec();
    inconsistent[1].vector = voice(30, 0);
    assert_eq!(
        models.identify_with_gate(&inconsistent).1,
        CallGate::InconsistentQuery
    );
    let mut short = base[..3].to_vec();
    for sample in &mut short {
        sample.range.end = sample.range.start + 4.0;
    }
    assert_eq!(
        models.identify_with_gate(&short).1,
        CallGate::BelowAutomaticDuration
    );

    let mut weak = base[..3].to_vec();
    for sample in &mut weak {
        sample.vector = vec![0.0; VOICE_DIMENSION];
        sample.vector[3] = 0.65;
        sample.vector[30] = (1.0_f32 - 0.65_f32.powi(2)).sqrt();
    }
    assert_eq!(
        models.identify_with_gate(&weak).1,
        CallGate::BelowAutomaticScore
    );

    let ambiguous = vec![
        model,
        diagnostic_profile("Fixture tie", uuid::Uuid::new_v4(), 3, 4),
    ];
    let models = CallModels::new(&ambiguous);
    assert_eq!(
        models.identify_with_gate(&base).1,
        CallGate::BelowAutomaticMargin
    );
    assert!(
        models
            .identify(&base)
            .iter()
            .all(|m| m.tier == MatchTier::Suggested)
    );
}

#[test]
fn diagnostic_wrong_top_and_no_samples_are_separate() {
    let profiles = vec![diagnostic_profile(
        "Fixture wrong",
        uuid::Uuid::new_v4(),
        3,
        4,
    )];
    let state = diagnostic_state(
        uuid::Uuid::new_v4(),
        "Fixture reference",
        call_samples("them 1", 3)[..2].to_vec(),
    );
    let fold = evaluate_diagnostics(&state, &profiles, Some("Fixture wrong"));
    assert_eq!((fold.abstained, fold.wrong, fold.false_target), (1, 0, 0));
    let d = fold.diagnostics.unwrap();
    assert_eq!((d.top_suggestion_wrong, d.top_suggestion_missing), (1, 0));
    assert_eq!(
        (
            d.false_target_top_suggestion,
            d.false_target_top_suggestion_turns
        ),
        (1, 4)
    );

    let empty = diagnostic_state(uuid::Uuid::new_v4(), "Fixture reference", vec![]);
    let fold = evaluate_diagnostics(&empty, &profiles, None);
    let d = fold.diagnostics.unwrap();
    assert_eq!(
        (
            d.query_clips_zero,
            d.query_seconds_zero,
            d.first_gate.no_samples,
            d.top_suggestion_missing
        ),
        (1, 1, 1, 1)
    );
}

#[test]
fn inventory_counts_unique_samples_and_held_out_models_without_identifiers() {
    let held = uuid::Uuid::new_v4();
    let training = uuid::Uuid::new_v4();
    let name = "Fixture private name";
    let mut profile = diagnostic_profile(name, training, 3, 3);
    // A duplicate independent sample across contributions counts once.
    profile.contributions.push(profile.contributions[0].clone());
    let held_profile = diagnostic_profile("Fixture withheld only", held, 5, 3);
    let mut wrong_model = diagnostic_profile("Fixture incompatible", training, 6, 3);
    wrong_model.model = "old-model".into();
    let mut state = diagnostic_state(held, name, call_samples("them 1", 3));
    state.timeline.push(AudioTurn {
        speaker: "unknown-private-label".into(),
        range: TurnAnchor {
            start: 40.0,
            end: 45.0,
        },
        source: Some(AttributionSource::System),
    });
    let second_state = diagnostic_state(
        training,
        "Another confirmed person",
        call_samples("them 1", 4),
    );
    let profiles = vec![profile, held_profile, wrong_model];
    let states = vec![state, second_state];
    let before = profiles.clone();
    let before_states = states.clone();
    let json = serde_json::to_value(inventory(&profiles, &states)).unwrap();
    assert_eq!(json["profileCount"], 3);
    assert_eq!(json["meetingsExamined"], 2);
    assert_eq!(json["profiles"][0]["enrollment"]["independentClips"], 3);
    assert_eq!(
        json["profiles"][0]["enrollment"]["independentSeconds"],
        18.0
    );
    assert_eq!(json["profiles"][0]["enrollment"]["contributingMeetings"], 1);
    assert_eq!(json["profiles"][0]["usableModel"], true);
    assert_eq!(json["profiles"][0]["referenceMeetingsWithHeldOutModel"], 1);
    assert_eq!(json["profiles"][2]["usableModel"], false);
    assert_eq!(
        json["folds"][0]["usableProfileOrdinals"],
        serde_json::json!([1])
    );
    assert_eq!(
        json["folds"][1]["usableProfileOrdinals"],
        serde_json::json!([2])
    );
    assert_eq!(json["unknownLabels"], 1);
    assert_eq!(json["unknownTurns"], 1);
    assert_eq!(json["confirmedWithoutUniqueProfile"]["labels"], 1);
    assert_eq!(
        json["confirmedPeopleWithoutUniqueProfile"][0]["meetings"],
        1
    );
    assert_eq!(
        json["confirmedReferences"]["queriesWithAutomaticSupport"],
        2
    );
    let out = json.to_string();
    for secret in [
        name,
        "Fixture withheld only",
        "Fixture incompatible",
        "Another confirmed person",
        "unknown-private-label",
        "synthetic-revision",
        "them 1",
        &held.to_string(),
        &training.to_string(),
    ] {
        assert!(!out.contains(secret), "private value leaked");
    }
    assert_eq!(profiles, before);
    assert_eq!(
        serde_json::to_value(states).unwrap(),
        serde_json::to_value(before_states).unwrap()
    );
}

#[test]
fn inventory_distinguishes_legacy_centroids_duplicate_names_and_unsupported_samples() {
    let id = uuid::Uuid::new_v4();
    let mut legacy = diagnostic_profile("Fixture legacy", id, 1, 1);
    legacy.contributions[0].voiceprint = Some(voice(1, 0));
    let mut duplicate = legacy.clone();
    duplicate.id = uuid::Uuid::new_v4();
    let mut mic = diagnostic_profile("Fixture mic", id, 2, 3);
    for sample in &mut mic.contributions[0].samples {
        sample.source = Some(AttributionSource::Microphone);
    }
    let profiles = vec![legacy, duplicate, mic];
    let report = serde_json::to_value(inventory(&profiles, &[])).unwrap();
    assert_eq!(report["profiles"][0]["enrollment"]["legacyCentroids"], 1);
    assert_eq!(report["profiles"][0]["enrollment"]["independentClips"], 0);
    assert_eq!(
        report["profiles"][0]["enrollment"]["independentSeconds"],
        0.0
    );
    assert_eq!(report["profiles"][0]["usableModel"], false); // duplicate name
    assert_eq!(report["profiles"][2]["enrollment"]["independentClips"], 0);
    assert_eq!(report["profiles"][2]["usableModel"], false);
}

#[test]
fn alias_audit_separates_display_names_and_confirmed_state_and_excludes_holdout() {
    let held = uuid::Uuid::new_v4();
    let train = uuid::Uuid::new_v4();
    let name = "Fixture private recurring";
    let mut state = diagnostic_state(held, name, call_samples("them 1", 3));
    state.revision = 1;
    let other = call_samples("them 2", 3)
        .into_iter()
        .map(|mut sample| {
            sample.range.start += 35.0;
            sample.range.end += 35.0;
            sample
        })
        .collect::<Vec<_>>();
    state.timeline.extend(other.iter().map(|s| AudioTurn {
        speaker: s.speaker.clone(),
        range: s.range,
        source: s.source,
    }));
    state.voice_samples.extend(other);
    let mut legacy = Assignment::new("them 2", Origin::Legacy, "synthetic-revision", vec![]);
    legacy.name = Some(name.into());
    state.assignments.push(legacy);
    let mut transcript = Transcript {
        segments: state
            .timeline
            .iter()
            .map(|t| {
                segment(
                    t.range.start,
                    t.range.end,
                    &t.speaker,
                    AttributionSource::System,
                )
            })
            .collect(),
        ..Default::default()
    };
    transcript
        .speaker_aliases
        .insert("them 1".into(), name.into());
    transcript
        .speaker_aliases
        .insert("them 2".into(), "  FIXTURE private recurring ".into());
    state.transcript_signature = Some(transcript_signature(&transcript));
    let profile = diagnostic_profile(name, train, 3, 4);
    let held_profile = diagnostic_profile("Fixture held only", held, 5, 4);
    let profiles = vec![profile, held_profile];
    let before = serde_json::to_value(&state).unwrap();
    let profiles_before = profiles.clone();
    let report = serde_json::to_value(alias_audit(&transcript, Some(&state), &profiles)).unwrap();
    assert_eq!(report["rawLabels"], 2);
    assert_eq!(report["rawTurns"], 8);
    assert_eq!(report["displayedAlias"]["labels"], 2);
    assert_eq!(report["distinctDisplayNames"], 1);
    assert_eq!(report["repeatedDisplayNameGroups"], 1);
    assert_eq!(report["alignedConfirmedAgrees"]["labels"], 1);
    assert_eq!(report["alignedLegacyAgrees"]["labels"], 1);
    assert_eq!(report["provisionalAliasAgreement"]["compared"]["labels"], 1);
    assert_eq!(
        report["provisionalAliasAgreement"]["aliasModelAvailable"]["labels"],
        1
    );
    assert_eq!(
        report["provisionalAliasAgreement"]["automaticAgrees"]["labels"],
        1
    );
    // The legacy alias is not promoted into the original confirmed replay.
    let confirmed = evaluate_diagnostics(&state, &profiles, Some(name));
    assert_eq!(confirmed.reference_labels, 1);
    let held_only = diagnostic_profile(name, held, 3, 4);
    let no_training =
        serde_json::to_value(alias_audit(&transcript, Some(&state), &[held_only])).unwrap();
    assert_eq!(
        no_training["provisionalAliasAgreement"]["aliasModelAvailable"]["labels"],
        0
    );
    assert_eq!(
        no_training["provisionalAliasAgreement"]["automaticAbstains"]["labels"],
        1
    );
    let serialized = report.to_string();
    for secret in [
        name,
        "them 1",
        "them 2",
        "words said here",
        "Fixture held only",
        &held.to_string(),
        &train.to_string(),
    ] {
        assert!(!serialized.contains(secret), "private data in audit");
    }
    assert_eq!(serde_json::to_value(&state).unwrap(), before);
    assert_eq!(profiles, profiles_before);
}

#[test]
fn alias_audit_blocks_stale_conflicting_disabled_and_unclear_candidate_references() {
    let held = uuid::Uuid::new_v4();
    let mut state = diagnostic_state(held, "Fixture original", call_samples("them 1", 3));
    state.revision = 1;
    let mut transcript = call_transcript("them 1");
    transcript
        .speaker_aliases
        .insert("them 1".into(), "Fixture conflicting".into());
    transcript.segments.push(segment(
        40.0,
        42.0,
        "them unclear",
        AttributionSource::System,
    ));
    transcript
        .speaker_aliases
        .insert("them unclear".into(), "Fixture same display".into());
    transcript
        .segments
        .push(segment(43.0, 45.0, "them 3", AttributionSource::Unknown));
    transcript
        .speaker_aliases
        .insert("them 3".into(), "Fixture same display".into());
    transcript
        .segments
        .push(segment(46.0, 47.0, "me", AttributionSource::Microphone));
    transcript
        .speaker_aliases
        .insert("orphan".into(), "Fixture orphan name".into());
    state.transcript_signature = Some(transcript_signature(&transcript));
    let report = serde_json::to_value(alias_audit(&transcript, Some(&state), &[])).unwrap();
    assert_eq!(report["alignedConflict"]["labels"], 1);
    assert_eq!(report["alignedAliasOnly"]["labels"], 2);
    assert_eq!(report["provisionalIneligible"]["labels"], 2);
    assert_eq!(report["provisionalAliasAgreement"]["compared"]["labels"], 0);
    assert_eq!(report["orphanAliasKeys"], 1);
    assert_eq!(report["rawSources"]["system"]["turns"], 5);
    assert_eq!(report["rawSources"]["unknownOrMixed"]["turns"], 1);
    assert_eq!(report["rawSources"]["microphone"]["turns"], 1);
    assert_eq!(report["repeatedDisplayNameGroups"], 1);
    state.assignments[0].automatic_disabled = true;
    let disabled = serde_json::to_value(alias_audit(&transcript, Some(&state), &[])).unwrap();
    assert_eq!(disabled["alignedDisabled"]["labels"], 1);
    state.transcript_signature = Some("stale".into());
    let stale = serde_json::to_value(alias_audit(&transcript, Some(&state), &[])).unwrap();
    assert_eq!(stale["stateAlignment"], "differentSignature");
    assert_eq!(stale["unlinkedAlias"]["labels"], 3);
    assert_eq!(stale["provisionalAliasAgreement"]["compared"]["labels"], 0);
    let missing = serde_json::to_value(alias_audit(&transcript, None, &[])).unwrap();
    assert_eq!(missing["stateAlignment"], "missingOrUnreadable");
    assert_eq!(missing["displayedAlias"]["labels"], 3);
}

#[test]
fn alias_audit_does_not_guess_conflicting_canonical_aliases_or_default_names() {
    let mut transcript = call_transcript("them 1");
    transcript
        .speaker_aliases
        .insert("them 1".into(), "Fixture one".into());
    transcript
        .speaker_aliases
        .insert(" THEM 1 ".into(), "Fixture two".into());
    transcript
        .segments
        .push(segment(35.0, 39.0, "them 2", AttributionSource::System));
    transcript
        .speaker_aliases
        .insert("them 2".into(), "Them 2".into()); // generated label, not a name
    let report = serde_json::to_value(alias_audit(&transcript, None, &[])).unwrap();
    assert_eq!(report["ambiguousAlias"]["labels"], 1);
    assert_eq!(report["noDisplayedAlias"]["labels"], 1);
    assert_eq!(report["distinctDisplayNames"], 0);
    assert_eq!(report["provisionalAliasAgreement"]["compared"]["labels"], 0);
}
