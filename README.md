# Klavier core module

[![Docs.rs](https://docs.rs/klavier-core/badge.svg)](https://docs.rs/klavier-core)

[Document](https://ruimo.github.io/klavier-core/)

## Note collisions

`Project::find_first_note_collision` finds overlapping notes of the same MIDI
pitch and channel within a bar, taking key signatures and accidentals into account.
`note_collision::resolve_note_collision` shortens the earlier note so its
playback no longer overlaps the later note.

## Simultaneous MIDI event ordering

Playback conversion sends events sharing an exact accumulated tick in this order:

1. Note Off (including Note On with velocity 0)
2. Note On with nonzero velocity
3. Control Change, including damper and soft pedals

Insertion order is preserved within each group. Distinct ticks keep chronological
order even when cycle conversion rounds them to the same cycle. The shared
`MidiSrc::in_playback_order` iterator also lets diagnostics label messages in
exactly the same order as playback. Ordering is prepared before real-time sending.

## Checks before release

```sh
cargo clippy --all-targets --all-features -- -D warnings
cargo test --all-features
```
