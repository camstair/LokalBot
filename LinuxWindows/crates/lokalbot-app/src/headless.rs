use chrono::{Local, NaiveDate, Utc};
use lokalbot_core::{Library, LibraryPaths, Settings};

#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    Health {
        day: Option<String>,
        json: bool,
    },
    Dream {
        day: Option<String>,
    },
    ExportDiagnostics(std::path::PathBuf),
    VoiceAliasAudit {
        explicit_root: bool,
        snapshot: Option<String>,
        output: Option<std::path::PathBuf>,
    },
    VoiceInventory {
        explicit_root: bool,
        output: Option<std::path::PathBuf>,
    },
    VoiceEvaluate {
        target: Option<String>,
        explicit_root: bool,
        diagnostics: bool,
        output: Option<std::path::PathBuf>,
    },
}

pub fn parse(arguments: &[String]) -> Option<Command> {
    let value = |flag: &str| {
        arguments
            .iter()
            .position(|argument| argument == flag)
            .and_then(|index| arguments.get(index + 1))
    };
    if arguments
        .iter()
        .any(|argument| argument == "--voice-alias-audit")
    {
        return Some(Command::VoiceAliasAudit {
            explicit_root: LibraryPaths::root_from_args(arguments).is_some(),
            snapshot: value("--voice-snapshot")
                .filter(|s| !s.starts_with("--"))
                .cloned(),
            output: value("--voice-report")
                .filter(|s| !s.starts_with("--"))
                .map(Into::into),
        });
    }
    if arguments
        .iter()
        .any(|argument| argument == "--voice-inventory")
    {
        return Some(Command::VoiceInventory {
            explicit_root: LibraryPaths::root_from_args(arguments).is_some(),
            output: value("--voice-report")
                .filter(|s| !s.starts_with("--"))
                .map(Into::into),
        });
    }
    if arguments
        .iter()
        .any(|argument| argument == "--voice-evaluate")
    {
        return Some(Command::VoiceEvaluate {
            target: value("--voice-target")
                .filter(|s| !s.starts_with("--"))
                .cloned(),
            explicit_root: LibraryPaths::root_from_args(arguments).is_some(),
            diagnostics: arguments
                .iter()
                .any(|argument| argument == "--voice-replay-diagnostics"),
            output: value("--voice-report")
                .filter(|s| !s.starts_with("--"))
                .map(Into::into),
        });
    }
    if arguments.iter().any(|argument| argument == "--health") {
        return Some(Command::Health {
            day: value("--day").cloned(),
            json: arguments.iter().any(|argument| argument == "--json"),
        });
    }
    if arguments.iter().any(|argument| argument == "--dream") {
        return Some(Command::Dream {
            day: value("--dream")
                .filter(|day| !day.starts_with("--"))
                .cloned(),
        });
    }
    value("--export-diagnostics").map(|path| Command::ExportDiagnostics(path.into()))
}

fn health(
    library: &Library,
    settings: &Settings,
    day: Option<&str>,
    json: bool,
) -> Result<(), String> {
    let day = match day {
        Some(key) => NaiveDate::parse_from_str(key, "%Y-%m-%d")
            .map_err(|_| format!("{key} isn't a day. Use YYYY-MM-DD."))?,
        None => Local::now().date_naive() - chrono::Duration::days(1),
    };
    let report = lokalbot_engine::health_check::report(library, settings, day, Utc::now())
        .map_err(|err| format!("{err:#}"))?;
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&report).map_err(|err| err.to_string())?
        );
    } else {
        print!("{}", report.markdown());
    }
    library
        .write_health_report(&report)
        .map_err(|err| format!("{err:#}"))?;
    Ok(())
}

fn voice_evaluate(
    paths: &LibraryPaths,
    target: Option<&str>,
    diagnostics: bool,
    output: Option<&std::path::Path>,
) -> anyhow::Result<()> {
    use lokalbot_core::voice::{Store, evaluate, evaluate_diagnostics};
    let library = Library::open_read_only(paths.clone())?;
    let key = lokalbot_engine::secrets::speaker_identity_key(false)?;
    let store = Store::new(paths.root().to_path_buf(), key, |_| false);
    let profiles = store.profiles()?.profiles;
    let mut folds = Vec::new();
    for meeting in library
        .list_meetings()?
        .iter()
        .filter(|m| !m.is_sample() && !m.is_live())
    {
        let state = store.state(meeting)?;
        let fold = if diagnostics {
            evaluate_diagnostics(&state, &profiles, target)
        } else {
            evaluate(&state, &profiles, target)
        };
        if fold.reference_labels > 0 {
            folds.push(fold);
        }
    }
    let report = serde_json::to_string_pretty(&serde_json::json!({
        "method": "held-out recorded evidence; boundaries not rerun",
        "profileCount": profiles.len(),
        "folds": folds
    }))?;
    if let Some(output) = output {
        use std::io::Write as _;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(output)?;
        file.write_all(report.as_bytes())?;
    } else {
        println!("{report}");
    }
    Ok(())
}

#[derive(Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct FileCounts {
    available: usize,
    missing: usize,
    unreadable_or_invalid: usize,
}

#[derive(Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct InventoryFiles {
    system_recordings: FileCounts,
    review_sidecars: FileCounts,
    meetings_with_review_file: usize,
    meetings_without_review_file: usize,
    review_directory_unreadable: usize,
    identity_states_missing: usize,
    identity_states_unreadable_or_invalid: usize,
    meetings_examined: usize,
}

fn inventory_files(
    library: &Library,
    meeting: &lokalbot_core::model::Meeting,
    counts: &mut InventoryFiles,
) {
    use std::io::ErrorKind;
    counts.meetings_examined += 1;
    let folder = library.meeting_dir(meeting);
    match library.audio(meeting).system {
        Some(path) => match lokalbot_audio::TrackReader::open(&path) {
            Ok(reader) if reader.frames() > 0 => counts.system_recordings.available += 1,
            _ => counts.system_recordings.unreadable_or_invalid += 1,
        },
        None => {
            // track_file ignores invalid recovery containers; distinguish that
            // from absent evidence. Check only known track filenames.
            let absent = ["system.wav", "system.flac", "system.m4a", "system.live.caf", "system.live.recovered.caf"]
                .iter().all(|file| matches!(std::fs::metadata(folder.join(file)), Err(e) if e.kind() == ErrorKind::NotFound));
            if absent {
                counts.system_recordings.missing += 1;
            } else {
                counts.system_recordings.unreadable_or_invalid += 1;
            }
        }
    }
    let Ok(entries) = std::fs::read_dir(folder) else {
        counts.review_directory_unreadable += 1;
        return;
    };
    let mut found = false;
    let mut incomplete = false;
    for entry in entries {
        let Ok(entry) = entry else {
            incomplete = true;
            continue;
        };
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if !name.starts_with("speaker-review-v1-") || !name.ends_with(".json") {
            continue;
        }
        found = true;
        // Same shape as the review UI, without exposing any of its values.
        #[derive(serde::Deserialize)]
        struct Review {
            turns: std::collections::BTreeMap<usize, String>,
            labels: std::collections::BTreeMap<String, String>,
        }
        let parsed = entry
            .metadata()
            .ok()
            .filter(|metadata| metadata.is_file() && metadata.len() <= 16 * 1024 * 1024)
            .and_then(|_| std::fs::read(entry.path()).ok())
            .and_then(|bytes| serde_json::from_slice::<Review>(&bytes).ok());
        if let Some(review) = parsed {
            let _ = (review.turns.len(), review.labels.len());
            counts.review_sidecars.available += 1;
        } else {
            counts.review_sidecars.unreadable_or_invalid += 1;
        }
    }
    if incomplete {
        counts.review_directory_unreadable += 1;
    }
    if found {
        counts.meetings_with_review_file += 1;
    } else if !incomplete {
        counts.meetings_without_review_file += 1;
        counts.review_sidecars.missing += 1;
    }
}

fn voice_inventory(paths: &LibraryPaths, output: Option<&std::path::Path>) -> anyhow::Result<()> {
    let key = lokalbot_engine::secrets::speaker_identity_key(false)?;
    voice_inventory_with_key(paths, output, key)
}

fn voice_inventory_with_key(
    paths: &LibraryPaths,
    output: Option<&std::path::Path>,
    key: [u8; 32],
) -> anyhow::Result<()> {
    use lokalbot_core::voice::{EVIDENCE_FOLDER, IDENTITY_FILE, Store, inventory};
    let library = Library::open_read_only(paths.clone())?;
    let store = Store::new(paths.root().to_path_buf(), key, |_| false);
    let profiles = store.profiles()?.profiles;
    let mut files = InventoryFiles::default();
    let mut states = Vec::new();
    for meeting in library
        .list_meetings()?
        .iter()
        .filter(|m| !m.is_sample() && !m.is_live())
    {
        inventory_files(&library, meeting, &mut files);
        let identity = library
            .meeting_dir(meeting)
            .join(EVIDENCE_FOLDER)
            .join(IDENTITY_FILE);
        if matches!(std::fs::metadata(identity), Err(e) if e.kind() == std::io::ErrorKind::NotFound)
        {
            files.identity_states_missing += 1;
            continue;
        }
        match store.state(meeting) {
            Ok(state) => states.push(state),
            Err(_) => files.identity_states_unreadable_or_invalid += 1,
        }
    }
    let report = serde_json::to_string_pretty(&serde_json::json!({
        "method": "local voice inventory; no enrollment or playback verification",
        "coverage": inventory(&profiles, &states),
        "files": files
    }))?;
    if let Some(output) = output {
        use std::io::Write as _;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(output)?;
        file.write_all(report.as_bytes())?;
    } else {
        println!("{report}");
    }
    Ok(())
}

fn voice_alias_audit(
    paths: &LibraryPaths,
    snapshot: &str,
    output: Option<&std::path::Path>,
) -> anyhow::Result<()> {
    let key = lokalbot_engine::secrets::speaker_identity_key(false)?;
    voice_alias_audit_with_key(paths, snapshot, output, key)
}

fn voice_alias_audit_with_key(
    paths: &LibraryPaths,
    snapshot: &str,
    output: Option<&std::path::Path>,
    key: [u8; 32],
) -> anyhow::Result<()> {
    use lokalbot_core::voice::{Store, alias_audit};
    anyhow::ensure!(
        matches!(snapshot, "current" | "backup"),
        "invalid snapshot designation"
    );
    let library = Library::open_read_only(paths.clone())?;
    let store = Store::new(paths.root().to_path_buf(), key, |_| false);
    let profiles = store.profiles()?.profiles;
    let mut reports = Vec::new();
    let mut transcript_missing = 0;
    let mut transcript_unreadable = 0;
    let mut state_unreadable = 0;
    let mut meetings_examined = 0;
    let mut refresh_markers_present = 0;
    let mut refresh_markers_unreadable = 0;
    for meeting in library
        .list_meetings()?
        .iter()
        .filter(|m| !m.is_sample() && !m.is_live())
    {
        meetings_examined += 1;
        match std::fs::metadata(
            library
                .meeting_dir(meeting)
                .join(lokalbot_core::library::REFRESH_MARKER),
        ) {
            Ok(meta) if meta.is_file() => refresh_markers_present += 1,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            _ => refresh_markers_unreadable += 1,
        }
        let transcript = match library.transcript(meeting) {
            Ok(Some(t)) => t,
            Ok(None) => {
                transcript_missing += 1;
                continue;
            }
            Err(_) => {
                transcript_unreadable += 1;
                continue;
            }
        };
        let state = match store.state(meeting) {
            Ok(s) => Some(s),
            Err(_) => {
                state_unreadable += 1;
                None
            }
        };
        reports.push(alias_audit(&transcript, state.as_ref(), &profiles));
    }
    let report = serde_json::to_string_pretty(&serde_json::json!({
        "method": "display alias reconciliation; provisional agreement is not confirmed accuracy",
        "operatorDesignatedSnapshot": snapshot,
        "meetingsExamined": meetings_examined,
        "transcriptsMissing": transcript_missing,
        "transcriptsUnreadable": transcript_unreadable,
        "identityStatesUnreadable": state_unreadable,
        "profileCount": profiles.len(),
        "refreshMarkersPresent": refresh_markers_present,
        "refreshMarkersUnreadable": refresh_markers_unreadable,
        "meetings": reports
    }))?;
    if let Some(output) = output {
        use std::io::Write as _;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(output)?;
        file.write_all(report.as_bytes())?;
    } else {
        println!("{report}");
    }
    Ok(())
}

pub fn run(command: &Command, paths: &LibraryPaths) -> i32 {
    if let Command::VoiceAliasAudit {
        explicit_root,
        snapshot,
        output,
    } = command
    {
        if !explicit_root
            || paths.root().canonicalize().ok().is_none_or(|root| {
                LibraryPaths::default_root().canonicalize().ok().as_ref() == Some(&root)
            })
        {
            eprintln!(
                "--voice-alias-audit requires --lokalbot-storage-root for an isolated library."
            );
            return 2;
        }
        let Some(snapshot) = snapshot
            .as_deref()
            .filter(|s| matches!(*s, "current" | "backup"))
        else {
            eprintln!("--voice-alias-audit requires --voice-snapshot current or backup.");
            return 2;
        };
        return match voice_alias_audit(paths, snapshot, output.as_deref()) {
            Ok(()) => 0,
            Err(_) => {
                eprintln!(
                    "Voice alias audit could not read the local library or its sealed evidence."
                );
                1
            }
        };
    }
    if let Command::VoiceInventory {
        explicit_root,
        output,
    } = command
    {
        if !explicit_root
            || paths.root().canonicalize().ok().is_none_or(|root| {
                LibraryPaths::default_root().canonicalize().ok().as_ref() == Some(&root)
            })
        {
            eprintln!(
                "--voice-inventory requires --lokalbot-storage-root for an isolated library."
            );
            return 2;
        }
        return match voice_inventory(paths, output.as_deref()) {
            Ok(()) => 0,
            Err(_) => {
                eprintln!(
                    "Voice inventory could not read the local library or its sealed evidence."
                );
                1
            }
        };
    }
    if let Command::VoiceEvaluate {
        target,
        explicit_root,
        diagnostics,
        output,
    } = command
    {
        if !explicit_root
            || paths.root().canonicalize().ok().is_none_or(|root| {
                LibraryPaths::default_root().canonicalize().ok().as_ref() == Some(&root)
            })
        {
            eprintln!("--voice-evaluate requires --lokalbot-storage-root for an isolated library.");
            return 2;
        }
        return match voice_evaluate(paths, target.as_deref(), *diagnostics, output.as_deref()) {
            Ok(()) => 0,
            Err(_) => {
                eprintln!(
                    "Voice evaluation could not read the local library or its sealed evidence."
                );
                1
            }
        };
    }
    let result = (|| -> Result<(), String> {
        let settings = Settings::load(&paths.settings_file());
        let library = Library::open(paths.clone()).map_err(|err| format!("{err:#}"))?;
        match command {
            Command::VoiceEvaluate { .. }
            | Command::VoiceInventory { .. }
            | Command::VoiceAliasAudit { .. } => unreachable!(),
            Command::Health { day, json } => health(&library, &settings, day.as_deref(), *json),
            Command::Dream { day } => {
                let day = lokalbot_engine::dreaming::validated_day(
                    day.as_deref(),
                    Local::now().date_naive(),
                )
                .map_err(|message| format!("--dream: {message}"))?;
                let report = lokalbot_engine::dreaming::review_once(&library, &settings, day)
                    .map_err(|err| format!("--dream: FAILED — {err:#}"))?;
                let kind = match &report.engine_name {
                    Some(engine) => format!("model ({engine})"),
                    None => match report.fallback_reason {
                        Some(reason) => format!("fallback ({reason:?})"),
                        None => "fallback (legacy)".to_string(),
                    },
                };
                println!(
                    "lokalbot --dream: {kind} → {}",
                    lokalbot_core::dream::DreamStore::new(paths.root())
                        .report_path(&report.day)
                        .display()
                );
                Ok(())
            }
            Command::ExportDiagnostics(destination) => {
                let manifest =
                    lokalbot_engine::diagnostics::export(&library, &settings, destination)
                        .map_err(|err| format!("{err:#}"))?;
                let missing = if manifest.missing.is_empty() {
                    "none".to_string()
                } else {
                    manifest.missing.join(", ")
                };
                println!(
                    "lokalbot --export-diagnostics: {} (missing: {missing})",
                    destination.display()
                );
                Ok(())
            }
        }
    })();
    match result {
        Ok(()) => 0,
        Err(message) => {
            eprintln!("lokalbot: {message}");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| value.to_string()).collect()
    }

    #[test]
    fn flags_parse_like_the_mac() {
        assert_eq!(parse(&args(&["lokalbot"])), None);
        assert_eq!(
            parse(&args(&["lokalbot", "--dream"])),
            Some(Command::Dream { day: None })
        );
        assert_eq!(
            parse(&args(&["lokalbot", "--dream", "2026-10-19"])),
            Some(Command::Dream {
                day: Some("2026-10-19".into())
            })
        );
        assert_eq!(
            parse(&args(&["lokalbot", "--health"])),
            Some(Command::Health {
                day: None,
                json: false
            })
        );
        assert_eq!(
            parse(&args(&[
                "lokalbot",
                "--health",
                "--day",
                "2026-10-15",
                "--json"
            ])),
            Some(Command::Health {
                day: Some("2026-10-15".into()),
                json: true
            })
        );
        assert_eq!(
            parse(&args(&["lokalbot", "--export-diagnostics", "/tmp/d.zip"])),
            Some(Command::ExportDiagnostics("/tmp/d.zip".into()))
        );
        assert_eq!(parse(&args(&["lokalbot", "--export-diagnostics"])), None);
    }

    #[test]
    fn voice_replay_diagnostics_are_opt_in_and_require_an_isolated_root() {
        let command = parse(&args(&["lokalbot", "--voice-evaluate"])).unwrap();
        assert_eq!(
            command,
            Command::VoiceEvaluate {
                target: None,
                explicit_root: false,
                diagnostics: false,
                output: None,
            }
        );
        let command = parse(&args(&[
            "lokalbot",
            "--voice-evaluate",
            "--voice-replay-diagnostics",
            "--voice-target",
            "Fixture",
            "--voice-report",
            "/tmp/report.json",
        ]))
        .unwrap();
        assert_eq!(
            command,
            Command::VoiceEvaluate {
                target: Some("Fixture".into()),
                explicit_root: false,
                diagnostics: true,
                output: Some("/tmp/report.json".into()),
            }
        );
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(run(&command, &LibraryPaths::new(dir.path())), 2);
    }

    #[test]
    fn inventory_is_separate_and_requires_isolated_root() {
        let command = parse(&args(&[
            "lokalbot",
            "--voice-inventory",
            "--voice-report",
            "inventory.json",
        ]))
        .unwrap();
        assert_eq!(
            command,
            Command::VoiceInventory {
                explicit_root: false,
                output: Some("inventory.json".into())
            }
        );
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(run(&command, &LibraryPaths::new(dir.path())), 2);
    }

    #[test]
    fn inventory_file_counts_distinguish_missing_and_invalid_evidence() {
        let dir = tempfile::tempdir().unwrap();
        let paths = LibraryPaths::new(dir.path());
        let library = Library::open(paths).unwrap();
        let meeting = library
            .create_meeting("Synthetic", "Test", lokalbot_core::time::now_seconds())
            .unwrap();
        let folder = library.meeting_dir(&meeting);
        let mut counts = InventoryFiles::default();
        inventory_files(&library, &meeting, &mut counts);
        assert_eq!(counts.system_recordings.missing, 1);
        assert_eq!(counts.meetings_without_review_file, 1);
        std::fs::write(folder.join("system.wav"), b"invalid").unwrap();
        std::fs::write(
            folder.join("speaker-review-v1-fixture.json"),
            br#"{"turns":{"0":"private fixture name"},"labels":{}}"#,
        )
        .unwrap();
        std::fs::write(folder.join("speaker-review-v1-invalid.json"), b"bad JSON").unwrap();
        let mut counts = InventoryFiles::default();
        inventory_files(&library, &meeting, &mut counts);
        assert_eq!(counts.system_recordings.unreadable_or_invalid, 1);
        assert_eq!(counts.review_sidecars.available, 1);
        assert_eq!(counts.review_sidecars.unreadable_or_invalid, 1);
        assert_eq!(counts.meetings_with_review_file, 1);
        let exported = serde_json::to_string(&counts).unwrap();
        assert!(!exported.contains("private fixture name"));
        assert!(!exported.contains("speaker-review-v1"));
    }

    #[test]
    fn inventory_read_only_report_does_not_overwrite_and_counts_missing_identity() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("isolated");
        let paths = LibraryPaths::new(root);
        let library = Library::open(paths.clone()).unwrap();
        let mut meeting = library
            .create_meeting("Synthetic", "Test", lokalbot_core::time::now_seconds())
            .unwrap();
        meeting.ended_at = Some(lokalbot_core::time::now_seconds());
        library.save_meeting(&meeting).unwrap();
        let meta = library
            .meeting_dir(&meeting)
            .join(lokalbot_core::library::META_FILE);
        let before = std::fs::read(&meta).unwrap();
        drop(library);
        let output = dir.path().join("new-report.json");
        voice_inventory_with_key(&paths, Some(&output), [7; 32]).unwrap();
        let report = std::fs::read(&output).unwrap();
        let json: serde_json::Value = serde_json::from_slice(&report).unwrap();
        assert_eq!(json["coverage"]["profileCount"], 0);
        assert_eq!(json["files"]["identityStatesMissing"], 1);
        assert_eq!(json["files"]["systemRecordings"]["missing"], 1);
        assert!(voice_inventory_with_key(&paths, Some(&output), [7; 32]).is_err());
        assert_eq!(std::fs::read(&output).unwrap(), report);
        assert_eq!(std::fs::read(&meta).unwrap(), before);
        assert!(
            !paths
                .root()
                .join(lokalbot_core::voice::PROFILES_FILE)
                .exists()
        );
    }

    #[test]
    fn alias_audit_requires_isolated_root_and_snapshot_designation() {
        let command = parse(&args(&[
            "lokalbot",
            "--voice-alias-audit",
            "--voice-snapshot",
            "backup",
            "--voice-report",
            "audit.json",
        ]))
        .unwrap();
        assert_eq!(
            command,
            Command::VoiceAliasAudit {
                explicit_root: false,
                snapshot: Some("backup".into()),
                output: Some("audit.json".into())
            }
        );
        let dir = tempfile::tempdir().unwrap();
        let paths = LibraryPaths::new(dir.path());
        assert_eq!(run(&command, &paths), 2);
        assert_eq!(
            run(
                &Command::VoiceAliasAudit {
                    explicit_root: true,
                    snapshot: Some("unspecified".into()),
                    output: None
                },
                &paths
            ),
            2
        );
    }

    #[test]
    fn alias_audit_reads_display_labels_without_enrolling_or_overwriting() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("isolated");
        let paths = LibraryPaths::new(root);
        let library = Library::open(paths.clone()).unwrap();
        let mut meeting = library
            .create_meeting("Synthetic", "Test", lokalbot_core::time::now_seconds())
            .unwrap();
        meeting.ended_at = Some(lokalbot_core::time::now_seconds());
        library.save_meeting(&meeting).unwrap();
        let transcript: lokalbot_core::model::Transcript = serde_json::from_value(serde_json::json!({
            "segments": [{"start":0.0,"end":6.0,"speaker":"them 1","text":"private fixture text","attribution":{"identity":"other","source":"system","method":"diarization"}}],
            "speakerAliases":{"them 1":"private fixture name"}
        })).unwrap();
        library.save_transcript(&meeting, &transcript).unwrap();
        let path = library
            .meeting_dir(&meeting)
            .join(lokalbot_core::library::TRANSCRIPT_FILE);
        let before = std::fs::read(&path).unwrap();
        drop(library);
        let output = dir.path().join("alias-report.json");
        voice_alias_audit_with_key(&paths, "backup", Some(&output), [7; 32]).unwrap();
        let report = std::fs::read(&output).unwrap();
        let json: serde_json::Value = serde_json::from_slice(&report).unwrap();
        assert_eq!(json["operatorDesignatedSnapshot"], "backup");
        assert_eq!(json["meetings"][0]["displayedAlias"]["turns"], 1);
        assert_eq!(json["meetings"][0]["unlinkedAlias"]["labels"], 1);
        assert_eq!(
            json["meetings"][0]["provisionalAliasAgreement"]["compared"]["labels"],
            0
        );
        let serialized = String::from_utf8(report.clone()).unwrap();
        assert!(!serialized.contains("private fixture"));
        assert!(!serialized.contains("them 1"));
        assert!(voice_alias_audit_with_key(&paths, "backup", Some(&output), [7; 32]).is_err());
        assert_eq!(std::fs::read(&output).unwrap(), report);
        assert_eq!(std::fs::read(&path).unwrap(), before);
        assert!(
            !paths
                .root()
                .join(lokalbot_core::voice::PROFILES_FILE)
                .exists()
        );
    }

    #[test]
    fn both_commands_run_against_a_temporary_library() {
        let dir = tempfile::tempdir().unwrap();
        let paths = LibraryPaths::new(dir.path());
        let code = run(
            &Command::Health {
                day: Some("2026-10-15".into()),
                json: true,
            },
            &paths,
        );
        assert_eq!(code, 0);
        assert!(
            dir.path()
                .join("diagnostics/health/2026-10-15.json")
                .is_file()
        );
        assert_eq!(
            run(
                &Command::Health {
                    day: Some("yesterday".into()),
                    json: false
                },
                &paths
            ),
            1
        );
        let zip = dir.path().join("out.zip");
        assert_eq!(run(&Command::ExportDiagnostics(zip.clone()), &paths), 0);
        assert!(zip.is_file());
    }
}
