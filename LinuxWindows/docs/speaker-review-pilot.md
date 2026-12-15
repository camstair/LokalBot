# Speaker review prototype

The prototype adds a local review layer to a finished meeting's **Transcript** tab.
It uses the existing timestamped transcript and the app's bounded audio player.
It doesn't change diarization, speaker-count estimation, or the 0.85 threshold
from the Windows pilot.

1. Open a completed meeting with its audio and choose **Transcript → Review speakers (prototype)**.
2. Next to an interruption, choose **Play & review turn**. Playback uses just that transcript span.
3. Type a person's name or select a suggested name from the review or meeting. Use **Assign this turn** to correct the selected span, or **Assign whole label** to assign all spans with that original machine label. Repeat for other machine labels that are the same person.
4. An individual correction takes priority over a whole-label assignment. **Clear turn** restores the label-level assignment or original label; **Clear label** removes the bulk assignment without deleting individual corrections.
5. Close and reopen the review. The saved corrections should still appear on those same spans.

Review assignments are stored in a local file alongside the meeting and associated with the exact
sequence of original speaker labels, timestamps, and displayed transcript text. A changed transcript
does not inherit these assignments automatically. Existing transcript text, timestamps, exports,
summaries, and remembered voice profiles are unchanged. The review is not a way to reconstruct a
turn omitted from the transcript, split a coalesced span, or compare two runs side by side.

## Native acceptance

Start with a disposable library, using a local recording with at least two discernible voices and a
brief interruption. Use the portable Windows ZIP, not the installer, for the first check.

- The selected span plays and stops. A separate interruption can be played without moving its boundaries.
- Assign the larger group to A and a single interruption to B. Reapply the whole group as A and
  verify B survives. Map a second machine label to A and verify both groups display A.
- Close and reopen the app, open the same meeting, and confirm the three assignments survive.
  Close review and verify the original transcript remains unchanged. Clear the individual correction
  and confirm its row returns to the label-wide value.
- Open a different meeting. It must not show corrections from the first one.
- Do not use a lower speaker count as evidence of correctness. Verify a few short turns by ear.
