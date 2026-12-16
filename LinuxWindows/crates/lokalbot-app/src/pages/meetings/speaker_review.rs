use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use anyhow::{Result, bail};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{Disableable as _, Sizable as _, v_flex};
use gpui_kit::{
    AnyElement, AppContext as _, Context, Entity, IntoElement as _, ParentElement as _,
    Styled as _, Window, div, px,
};
use lokalbot_core::library::{read_json, sha256_hex, write_json};
use serde::{Deserialize, Serialize};

use super::MeetingsPage;
use super::model::{MeetingDoc, TranscriptRow};
use crate::i18n::h_flex;
use crate::theme::{LbThemeExt as _, ty};

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
struct Corrections {
    turns: BTreeMap<usize, String>,
    labels: BTreeMap<String, String>,
}

impl Corrections {
    fn name(&self, row: usize, label: &str) -> Option<&str> {
        self.turns
            .get(&row)
            .or_else(|| self.labels.get(label))
            .map(String::as_str)
    }

    fn set(&mut self, row: usize, label: &str, scope: Scope, name: Option<&str>) -> Result<()> {
        let value = name
            .map(str::trim)
            .map(|s| {
                if s.is_empty() || s.chars().count() > 80 || s.chars().any(char::is_control) {
                    bail!("Enter a speaker name between 1 and 80 characters.");
                }
                Ok(s.to_owned())
            })
            .transpose()?;
        match (scope, value) {
            (Scope::Turn, Some(s)) => {
                self.turns.insert(row, s);
            }
            (Scope::Label, Some(s)) => {
                self.labels.insert(label.to_owned(), s);
            }
            (Scope::Turn, None) => {
                self.turns.remove(&row);
            }
            (Scope::Label, None) => {
                self.labels.remove(label);
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
enum Scope {
    Turn,
    Label,
}

pub(super) struct SpeakerReview {
    path: PathBuf,
    corrections: Corrections,
    selected: Option<(usize, Entity<InputState>)>,
    status: String,
    saving_voice: bool,
}

fn row_fingerprint(rows: &[TranscriptRow]) -> Result<String> {
    // Bind row indexes to the exact ordered transcript content, not to display
    // names or aliases. A reprocess cannot silently apply old row edits to new text.
    let rows: Vec<_> = rows
        .iter()
        .map(|r| {
            (
                r.start.to_bits(),
                r.end.to_bits(),
                r.speaker.as_str(),
                r.text.to_string(),
            )
        })
        .collect();
    Ok(sha256_hex(&serde_json::to_vec(&rows)?))
}

fn sidecar(doc: &MeetingDoc) -> Result<PathBuf> {
    let key = row_fingerprint(&doc.rows)?;
    Ok(doc.folder.join(format!("speaker-review-v1-{key}.json")))
}

impl MeetingsPage {
    pub(super) fn reconcile_speaker_review(&mut self, doc: &MeetingDoc) {
        if self
            .speaker_review
            .as_ref()
            .is_some_and(|review| sidecar(doc).ok().as_ref() != Some(&review.path))
        {
            self.speaker_review = None;
        }
    }

    pub(super) fn toggle_speaker_review(&mut self, cx: &mut Context<Self>) {
        if self.speaker_review.as_ref().is_some_and(|r| r.saving_voice) {
            return;
        }
        if self.speaker_review.take().is_some() {
            self.transcript_state.remeasure();
            cx.notify();
            return;
        }
        let Some(doc) = self.doc.as_ref() else { return };
        if doc.rows.is_empty() || doc.meeting.is_live() {
            return;
        }
        let opened = sidecar(doc).and_then(|path| {
            let corrections = read_json(&path)?.unwrap_or_default();
            Ok(SpeakerReview {
                path,
                corrections,
                selected: None,
                status: String::new(),
                saving_voice: false,
            })
        });
        match opened {
            Ok(review) => {
                self.speaker_review = Some(review);
                self.transcript_state.remeasure();
            }
            Err(err) => self.data.update(cx, |data, cx| {
                data.show_error(format!("Could not open speaker review: {err:#}"), cx)
            }),
        }
        cx.notify();
    }

    fn select_review_turn(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(doc) = self.doc.as_ref() else { return };
        let Some(row) = doc.rows.get(index) else {
            return;
        };
        let Some(review) = self.speaker_review.as_mut() else {
            return;
        };
        let range = (row.start, row.end);
        if review
            .selected
            .as_ref()
            .is_none_or(|(old, _)| *old != index)
        {
            let name = review
                .corrections
                .name(index, &row.speaker)
                .unwrap_or_default()
                .to_owned();
            let field = cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(crate::i18n::placeholder("Speaker name", window, cx))
                    .default_value(name)
            });
            if let Some((old, _)) = review.selected.replace((index, field)) {
                self.transcript_state.remeasure_items(old + 1..old + 2);
            }
            self.transcript_state.remeasure_items(index + 1..index + 2);
            review.status.clear();
        }
        if range.0.is_finite() && range.1.is_finite() && range.1 > range.0 && self.player.is_some()
        {
            self.play_excerpt(range.0, range.1, cx);
        }
        cx.notify();
    }

    fn save_review_name(
        &mut self,
        index: usize,
        scope: Scope,
        clear: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(doc) = self.doc.as_ref() else { return };
        let Some(row) = doc.rows.get(index) else {
            return;
        };
        let Some(review) = self.speaker_review.as_mut() else {
            return;
        };
        let Some((selected, field)) = review.selected.as_ref() else {
            return;
        };
        if *selected != index || review.saving_voice {
            return;
        }
        let value = (!clear).then(|| field.read(cx).value().to_string());
        let result = (|| -> Result<Corrections> {
            if sidecar(doc)? != review.path {
                bail!("The transcript changed. Reopen speaker review before saving.");
            }
            let disk: Corrections = read_json(&review.path)?.unwrap_or_default();
            if disk != review.corrections {
                bail!("The review changed elsewhere. Reopen it before saving.");
            }
            let mut next = review.corrections.clone();
            next.set(index, &row.speaker, scope, value.as_deref())?;
            write_json(&review.path, &next)?;
            Ok(next)
        })();
        match result {
            Ok(next) => {
                review.corrections = next;
                review.status = "Review saved. Checking for clean voice samples…".into();
                let library = self.data.read(cx).library.clone();
                let meeting = doc.meeting.clone();
                let transcript = doc.transcript.clone();
                let path = review.path.clone();
                let snapshot = review.corrections.clone();
                let edited: Vec<_> = doc
                    .rows
                    .iter()
                    .enumerate()
                    .filter_map(|(i, row)| {
                        let name = snapshot.name(i, &row.speaker)?;
                        Some(lokalbot_core::voice::ReviewedTurn {
                            label: row.speaker.clone(),
                            range: lokalbot_core::voice::TurnAnchor {
                                start: row.start,
                                end: row.end,
                            },
                            name: name.to_owned(),
                        })
                    })
                    .collect();
                // Serialize review writes for this meeting while the encrypted
                // training update runs. Don't hash or read recordings on the UI thread.
                review.saving_voice = true;
                cx.spawn(async move |this, cx| {
                    let result = cx
                        .background_spawn(async move {
                            let memory = lokalbot_engine::voice::memory(&library);
                            let transcript =
                                transcript.ok_or(lokalbot_core::voice::Failure::Stale)?;
                            memory.update_review_voice(&meeting, &transcript, &edited)
                        })
                        .await;
                    let _ = this.update(cx, |this, cx| {
                        if let Some(review) = this.speaker_review.as_mut()
                            && review.path == path
                            && review.corrections == snapshot
                        {
                            review.saving_voice = false;
                            review.status = match result {
                                Ok(0) => {
                                    "Review saved. No eligible clean clips to remember.".into()
                                }
                                Ok(n) => format!(
                                    "Review saved. {n} clean clips linked to remembered voices."
                                ),
                                Err(_) => "Review saved. Voice memory could not be updated.".into(),
                            };
                            cx.notify();
                        }
                    });
                })
                .detach();
            }
            Err(err) => review.status = format!("Not saved: {err:#}"),
        }
        cx.notify();
    }

    pub(super) fn render_speaker_review_controls(
        &self,
        doc: &MeetingDoc,
        index: usize,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let review = self.speaker_review.as_ref()?;
        let row = doc.rows.get(index)?;
        let lb = cx.lb().clone();
        let original = lokalbot_core::Transcript::default_speaker_name(&row.speaker);
        let label_text = match review.corrections.name(index, &row.speaker) {
            Some(name) => format!("Reviewed: {name} · Original label: {original}"),
            None => format!("Original label: {original}"),
        };
        let mut panel = v_flex().gap(px(5.)).py(px(4.)).pl(px(42.)).child(
            h_flex()
                .gap(px(8.))
                .items_center()
                .child(
                    Button::new(("review-turn", index))
                        .ghost()
                        .xsmall()
                        .label(if self.player.is_some() {
                            "Play & review turn"
                        } else {
                            "Review turn"
                        })
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.select_review_turn(index, window, cx)
                        })),
                )
                .child(
                    div()
                        .text_size(ty::SECONDARY)
                        .text_color(lb.text_secondary)
                        .child(label_text),
                ),
        );
        let Some((selected, field)) = &review.selected else {
            return Some(panel.into_any_element());
        };
        if *selected != index {
            return Some(panel.into_any_element());
        }
        let count = doc.rows.iter().filter(|r| r.speaker == row.speaker).count();
        let exceptions = review
            .corrections
            .turns
            .keys()
            .filter(|i| doc.rows.get(**i).is_some_and(|r| r.speaker == row.speaker))
            .count();
        let names: BTreeSet<String> = doc
            .stored_names
            .values()
            .chain(review.corrections.turns.values())
            .chain(review.corrections.labels.values())
            .filter(|s| !s.trim().is_empty())
            .cloned()
            .collect();
        let mut picks = h_flex().gap(px(5.)).flex_wrap();
        for (i, name) in names.into_iter().take(8).enumerate() {
            let input = field.clone();
            picks = picks.child(
                Button::new(("review-pick", i))
                    .ghost()
                    .xsmall()
                    .label(name.clone())
                    .on_click(cx.listener(move |_this, _, window, cx| {
                        input.update(cx, |input, cx| input.set_value(name.clone(), window, cx));
                    })),
            );
        }
        let scoping = if exceptions > 0 {
            format!(
                "{count} turns have this label. {exceptions} individual corrections take priority."
            )
        } else {
            format!("{count} turns have this label.")
        };
        panel = panel.child(
            v_flex()
                .w_full()
                .gap(px(6.))
                .p(px(9.))
                .rounded(px(6.))
                .bg(lb.group_fill)
                .child(
                    div()
                        .text_size(ty::SECONDARY)
                        .text_color(lb.text)
                        .child(scoping),
                )
                .child(div().max_w(px(340.)).child(Input::new(field).small()))
                .child(picks)
                .child(
                    h_flex()
                        .flex_wrap()
                        .gap(px(6.))
                        .child(
                            Button::new("review-save-turn")
                                .outline()
                                .xsmall()
                                .label("Assign this turn")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.save_review_name(index, Scope::Turn, false, cx)
                                })),
                        )
                        .child(
                            Button::new("review-save-label")
                                .outline()
                                .xsmall()
                                .label("Assign whole label")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.save_review_name(index, Scope::Label, false, cx)
                                })),
                        )
                        .child(
                            Button::new("review-clear-turn")
                                .ghost()
                                .xsmall()
                                .label("Clear turn")
                                .disabled(!review.corrections.turns.contains_key(&index))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.save_review_name(index, Scope::Turn, true, cx)
                                })),
                        )
                        .child(
                            Button::new("review-clear-label")
                                .ghost()
                                .xsmall()
                                .label("Clear label")
                                .disabled(!review.corrections.labels.contains_key(&row.speaker))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.save_review_name(index, Scope::Label, true, cx)
                                })),
                        ),
                )
                .child(
                    div()
                        .text_size(ty::SECONDARY)
                        .text_color(lb.text)
                        .child(review.status.clone()),
                ),
        );
        Some(panel.into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn label_names_do_not_invalidate_review_but_reprocessing_does() {
        let original = TranscriptRow {
            start: 10.0,
            end: 10.8,
            speaker: "speaker 8".into(),
            name: "Speaker 8".into(),
            color: 8,
            text: "Right, okay.".into(),
            begins_turn: true,
        };
        let mut revised = original.clone();
        revised.name = "A".into();
        assert_eq!(
            row_fingerprint(&[original.clone()]).unwrap(),
            row_fingerprint(&[revised.clone()]).unwrap()
        );
        revised.start = 10.3;
        assert_ne!(
            row_fingerprint(&[original]).unwrap(),
            row_fingerprint(&[revised]).unwrap()
        );
    }

    #[test]
    fn group_edits_leave_interruption_overrides_intact() {
        let mut c = Corrections::default();
        c.set(1, "speaker 8", Scope::Turn, Some("B")).unwrap();
        c.set(0, "speaker 8", Scope::Label, Some(" A ")).unwrap();
        c.set(3, "speaker 11", Scope::Label, Some("A")).unwrap();
        assert_eq!(c.name(0, "speaker 8"), Some("A"));
        assert_eq!(c.name(1, "speaker 8"), Some("B"));
        assert_eq!(c.name(3, "speaker 11"), Some("A"));
        assert_eq!(c.name(4, "speaker 2"), None);
        c.set(0, "speaker 8", Scope::Label, None).unwrap();
        assert_eq!(c.name(0, "speaker 8"), None);
        assert_eq!(c.name(1, "speaker 8"), Some("B"));
    }

    #[test]
    fn local_sidecar_round_trips_and_invalid_names_do_not_mutate_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("review.json");
        let mut c = Corrections::default();
        assert!(c.set(0, "speaker 1", Scope::Turn, Some("a\nb")).is_err());
        assert_eq!(c.name(0, "speaker 1"), None);
        c.set(0, "speaker 1", Scope::Turn, Some("Ángela")).unwrap();
        write_json(&path, &c).unwrap();
        let mut reloaded: Corrections = read_json(&path).unwrap().unwrap();
        assert_eq!(c, reloaded);
        reloaded.set(0, "speaker 1", Scope::Turn, None).unwrap();
        write_json(&path, &reloaded).unwrap();
        assert_eq!(
            read_json::<Corrections>(&path).unwrap().unwrap(),
            Corrections::default()
        );
    }
}
