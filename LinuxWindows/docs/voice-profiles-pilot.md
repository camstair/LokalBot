# Local voice profile pilot (LB-VOICEPROFILE-1)

Only use an isolated portable library. Do not replace the normal install.
The pilot changes remembered voice matching, not diarization or transcription.
All recognition and profile work stays local.

## What changed

- Compatible profiles with the same normalized name resolve to one stable
  profile. Use distinct names for different people. Explicit local-user
  conflicts are not merged and that ambiguous name is not matched in call audio.
- Profiles keep independent, confirmed chunks rather than one average per
  label. A confirmed label can contribute even if it has fewer than three
  clips; a new model needs at least three agreeing clips and an agreeing majority.
  Overlapping, silent, heavily clipped, nonfinite and inconsistent examples
  are excluded by the capture, selection or matching stages. No SNR estimator.
- The authenticated profile format is still version 1 with a backward-readable
  optional review-mask field. Existing same-name records coalesce in memory and
  are saved as one on a profile write. Legacy centroids remain a fallback
  until enough individual clips exist. Keep a sealed backup with its existing
  local credential store; do not upload it or the key. An older build is not
  guaranteed to honor the new optional masks.
- Normal manual names feed local memory. Review corrections can contribute
  eligible system-audio clips; a per-turn correction overrides its label.
  Any old training clip overlapping the reviewed span is suppressed rather
  than relabeled by guess. Clearing an override restores the remaining review
  or original contribution. Existing historical review sidecars are not
  imported automatically; a new review save applies the current review.
- Under **Settings → Meetings → Manage remembered people**, **Check saved
  meetings** queues the saved-name backfill, including replacing eligible
  legacy centroids from still-available evidence. Reopen after the worker
  has finished. Old aliases without a confirmed origin must be confirmed
  again; the job does not assume they were human decisions. Insufficient or
  missing evidence remains untrained. Each profile retains up to 24 recent
  contributions; this is a bounded local pilot, not an unlimited archive.
- The normal default is still suggestions. Automatic application in newly
  processed meetings can be enabled for the isolated pilot by setting
  `LOKALBOT_EXPERIMENTAL_VOICE_AUTO=1` for that process. It applies only the
  existing automatic tier (at least three agreeing query clips totaling
  15 seconds, score at least 0.70, margin at least 0.15). It excludes the
  target meeting from the profile. Guesses never train the profile.
- A missed interruption without its own row cannot be recovered here. This
  pilot does not re-cut or re-cluster the recording or guess at isolated
  two-word turns. It preserves the existing segmentation and thresholds.
  Compare stock and pilot at the same spots separately before claiming
  segmentation parity with stock.

## Read-only held-out replay

Close the portable app after the queue has finished. Use the same Windows
account so the existing local credential is available. The aggregate-only
report does not include names, IDs, timestamps, audio, text or embeddings.

```powershell
Start-Process -Wait -FilePath '.\LokalBot.exe' -ArgumentList '--lokalbot-storage-root "C:\Test\LokalBot-copy" --voice-evaluate --voice-target "Name on this PC" --voice-report "C:\Test\voice-folds.json"'
```

The output path must not already exist. The command does not reprocess audio
or persist predictions, and it requires an explicit non-default root. Each
fold removes all profile contributions from the held-out meeting before
predicting. Scoring uses confirmed normal-dialog labels only; planned
per-turn ground truth and independent listening remain separate. A wrong label
in the reference will make its entire row count unreliable. “Turns” below
are existing transcript rows inherited from a label prediction, not independent
acoustic predictions. An empty fold list means no usable confirmed reference,
not a pass. Some people only appear in one source meeting, so their held-out
fold cannot test known-person recall for them.

For the target, report `targetCorrectTurns / targetTurns` and
`falseTargetTurns / otherReferenceTurns`, with counts and abstentions.
Check the candidate targets of 90% recall and at most 3% false target
attribution, not a publication guarantee. With only a few meetings, report
every fold, not just pooled percentages. `distinctAfter` is the simulation's
display-name count with abstained labels still separate, not a diarization score.
Also spot-check a short existing turn, a quiet voice and a frequent turn;
do not use count reduction or unchanged boundaries as proof of correctness.

Before broader testing: confirm review playback; clear a review override
and reopen; verify remembered voices show one entry for a compatible duplicate;
try a new *confirmed* name after a one-clip label; verify forget and correction
do not leave that clip in the old person's active model. Return aggregates only.

### Opt-in aggregate replay diagnostics (diagnostic prototype)

On the isolated pilot copy only, add `--voice-replay-diagnostics` to the
existing replay command and use a **new** report filename. The ordinary
`--voice-evaluate` output is unchanged without this flag. For example:

```powershell
Start-Process -Wait -FilePath '.\LokalBot.exe' -ArgumentList '--lokalbot-storage-root "C:\Test\LokalBot-copy" --voice-evaluate --voice-replay-diagnostics --voice-target "Name on this PC" --voice-report "C:\Test\voice-folds-diagnostic.json"'
```

No training, backfill, auto-naming switch or library write is performed by the
replay. Existing held-out folds are unchanged. The optional fold
`diagnostics` contains only aggregate counts:

- `trainingProfileRows` and `usableModels` after holdout, plus reference,
  target and other-reference labels whose confirmed person has a usable model.
  Target/other fields are only counted if a target was supplied.
- Query clip-count and duration buckets over confirmed reference labels,
  using the same eligible samples as the existing replay. Each bucket group
  sums to `referenceLabels`.
- `firstGate`: one mutually exclusive earliest outcome per reference label,
  in order: no clips, fewer than two clips, inconsistent query, no usable
  models, below suggestion score, too few clips for automatic, insufficient
  duration, below automatic score, below margin, or automatic. A missing
  reference-person model can coexist with another usable model; inspect the
  dedicated model counts as well. These are first-failure counts, not
  independent pass rates for later gates.
- `topSuggestionCorrect`, `topSuggestionWrong`, and
  `topSuggestionMissing` count the highest-ranked returned suggestion
  (including a candidate already eligible for Automatic) against the
  confirmed reference. These sum to `referenceLabels`; compare separately
  with unchanged `correct`, `wrong`, and `abstained` automatic counts. The
  corresponding target-suggestion counts (when a target was supplied) separate
  correct, wrong, and missing top suggestions for the target from false
  target suggestions on other reference labels, with correct and false target
  turn counts using the same transcript denominator as the existing report.

Report only these counts to the project team, never identities, audio,
transcript text, embeddings, raw evidence or meeting identifiers. Review the
headless report before deciding on a new training/matching change. Do not
treat abstention alone as proof of accurate recognition or loosen the
thresholds based on label counts.

### Opt-in read-only enrollment inventory

Use the exact inventory build on the isolated pilot root (same local key).
The report is new, not an extension of the old replay JSON:

```powershell
Start-Process -Wait -FilePath '.\LokalBot.exe' -ArgumentList '--lokalbot-storage-root "C:\Test\LokalBot-copy" --voice-inventory --voice-report "C:\Test\voice-inventory.json"'
```

The report lists anonymous profile ordinals scoped to one report. Enrollment
counts share the matcher's independent sample filters and deduplication;
legacy centroids are separate and not counted as independent clips or seconds.
The usable model flag applies the actual matcher, including agreeing-majority
and duplicate-name checks. A contributing meeting can include legacy evidence.
Each fold excludes the entire meeting and includes usable profile ordinals.
Confirmed-reference counts follow the existing replay definition; unknown
labels/turns and references without a unique profile are separate, including an
anonymous distribution of confirmed names without a unique profile. Query support
counts measure sample count/duration eligibility, not correct recognition.
Unknown labels are not assumed to share an identity. No stable identifiers,
names, timestamps, audio, text, paths or vectors appear in the report.

Recording availability checks the selected system track can be opened with a
positive frame count; this does not verify all audio decodes. Review-sidecar
counts inspect available v1 JSON structure, including older sidecars; valid
structure does not prove it matches the current transcript. Missing review
files are counted per meeting, available/invalid per file. Directory and
missing identity files and identity read failures are separate; unreadable/invalid includes unsupported
or inaccessible files and is not proof of corruption. No raw evidence leaves
the application. No training, writing library data, or automatic naming.
Compare coverage before asking for narrowly targeted new confirmed examples.

### Display-alias reconciliation (read-only)

A displayed speaker name in `transcript.json` (`speakerAliases`) is not necessarily
a saved human naming decision in sealed identity state. The inventory's unknown
counts mean **not confirmed in sealed state**, not necessarily unnamed in the UI.
Older names can be Legacy, calendar/automatic, or saved in the plain transcript
when a sealed write failed. Existing training and confirmed replay intentionally
require confirmed/corrected assignments. Do not treat all aliases as trusted,
even if multiple raw labels happen to share a display name.

Run a separate count-only audit against an isolated snapshot, with the existing
local key. The operator must designate whether the audited copy is the current
test state or a frozen backup and verify its file hashes before/after:

```powershell
Start-Process -Wait -FilePath '.\LokalBot.exe' -ArgumentList '--lokalbot-storage-root "C:\Test\LokalBot-copy" --voice-alias-audit --voice-snapshot current --voice-report "C:\Test\alias-audit-current.json"'
```

Use `backup` for the frozen backup, not the changed current copy. The snapshot
field is the operator's designation, not proof of snapshot contents. Do not
restore or change any library to run this audit. The report contains only
counts and categorical state alignment; no names, IDs, dates, paths, audio,
text, or embeddings. It groups aliases by normalized display name internally;
this measures display grouping, not proof that the labels are the same person.
Raw transcript row counts are separate from sealed timeline counts, and
system/microphone/mixed-or-unknown labels are counted separately.
The generated-notes refresh marker is counted for context only; it signals
invalidated summaries/outcomes, not the provenance of a speaker alias.
Confirmed/legacy/automatic agreement, conflict, disabled assignment, unlinked
state, and alias-only cases are distinguished. Missing/stale signatures are
not used for candidate comparisons.

The separate `provisionalAliasAgreement` counts matching results against
unverified display aliases only where transcript signature aligns and label
is a confirmable system-audio category. It holds out all contributions from
that meeting, excludes ambiguous, disabled, conflicting and unclear labels,
and distinguishes model availability, agreement, disagreement and abstention.
These are **agreement with displayed aliases**, never accuracy/recall/precision
or proof the assigned names are correct. The original confirmed inventory,
replay metrics, enrollment logic and thresholds stay unchanged. Do not
auto-confirm, train, backfill, or change thresholds based on the audit.
