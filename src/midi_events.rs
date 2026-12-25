use std::{collections::{BTreeMap, HashMap}, rc::Rc};
use error_stack::Report;
use klavier_helper::{bag_store::BagStore, sliding, store::Store};
use crate::{bar::Bar, bar::RepeatSet, channel::Channel, ctrl_chg::CtrlChg, duration::Duration, global_repeat::RenderRegionWarning, have_start_tick::HaveStartTick, key::Key, note::Note, octave::Octave, pitch::Pitch, repeat::{AccumTick, Chunk, RenderRegionError, render_region}, repeat_set, rhythm::Rhythm, sharp_flat::SharpFlat, solfa::Solfa, tempo::{Tempo, TempoValue}, velocity::Velocity};
use crate::project::{tempo_at, ModelChangeMetadata};

/// MIDI event source representing different types of MIDI messages.
///
/// This enum encapsulates the three main types of MIDI messages used
/// in this library: note on, note off, and control change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MidiSrc {
    /// MIDI Note On message - starts playing a note.
    NoteOn {
        /// The MIDI channel (0-15).
        channel: Channel,
        /// The pitch of the note.
        pitch: Pitch,
        /// The velocity (volume) of the note.
        velocity: Velocity,
    },
    /// MIDI Note Off message - stops playing a note.
    NoteOff {
        /// The MIDI channel (0-15).
        channel: Channel,
        /// The pitch of the note to stop.
        pitch: Pitch,
    },
    /// MIDI Control Change message - modifies a controller value.
    CtrlChg {
        /// The MIDI channel (0-15).
        channel: Channel,
        /// The controller number (0-127).
        number: u8,
        /// The controller value.
        velocity: Velocity,
    },
}

impl MidiSrc {
    /// Iterates events at one exact tick in playback order: Note Off, Note On,
    /// then Control Change. Zero-velocity Note On is treated as Note Off.
    /// Original order within each group is preserved without allocating.
    /// Do not combine distinct ticks before calling this, even if cycle rounding
    /// maps those ticks to the same cycle.
    pub fn in_playback_order(events: &[Self]) -> impl Iterator<Item = &Self> {
        (0..3).flat_map(move |priority| {
            events.iter().filter(move |event| event.playback_priority() == priority)
        })
    }

    fn playback_priority(&self) -> u8 {
        match self {
            Self::NoteOff { .. } => 0,
            Self::NoteOn { velocity, .. } if velocity.as_u8() == 0 => 0,
            Self::NoteOn { .. } => 1,
            Self::CtrlChg { .. } => 2,
        }
    }

    /// Renders this MIDI event to raw MIDI bytes.
    ///
    /// # Arguments
    ///
    /// * `buf` - The buffer to append the MIDI bytes to.
    fn render_to(self, buf: &mut Vec<u8>) {
        match self {
            MidiSrc::NoteOn {
                channel,
                pitch,
                velocity,
            } => {
                buf.push(0b10010000 | channel.as_u8());
                buf.push(pitch.value());
                buf.push(velocity.as_u8());
            }
            MidiSrc::NoteOff { channel, pitch } => {
                buf.push(0b10010000 | channel.as_u8());
                buf.push(pitch.value());
                buf.push(0);
            }
            MidiSrc::CtrlChg {
                channel,
                number,
                velocity,
            } => {
                buf.push(0b10110000 | channel.as_u8());
                buf.push(number);
                buf.push(velocity.as_u8());
            }
        }
    }
}


/// Playback data containing MIDI events organized by audio cycles.
///
/// This structure is optimized for real-time audio playback, with MIDI events
/// indexed by audio cycle numbers rather than musical ticks.
#[derive(Clone)]
pub struct PlayData {
    /// MIDI data organized by audio cycle, where each cycle contains
    /// a vector of MIDI messages (each message is a Vec<u8>).
    pub midi_data: Store<u64, Vec<Vec<u8>>, ()>,
    
    /// Tracking table mapping cycles to accumulated ticks and tempo values.
    /// Key: cycle, Value: (accumulated tick, tempo)
    table_for_tracking: Store<u64, (AccumTick, TempoValue), ()>,
    
    /// Chunks representing the structure of repeats in the music.
    chunks: Store<AccumTick, Chunk, ()>,
}

impl PlayData {
    /// Converts an audio cycle number to an accumulated tick position.
    ///
    /// This is used for tracking playback position in musical time.
    ///
    /// # Arguments
    ///
    /// * `cycle` - The audio cycle number.
    /// * `sampling_rate` - The audio sampling rate (e.g., 48000 Hz).
    ///
    /// # Returns
    ///
    /// The accumulated tick position corresponding to the given cycle.
    pub fn cycle_to_tick(&self, cycle: u64, sampling_rate: u32) -> AccumTick {
        match self.table_for_tracking.just_before(cycle).next() {
            Some((c, (tick, tempo))) => {
                tick + ((cycle - c) * tempo.as_u16() as u64 * Duration::TICK_RESOLUTION as u64
                    / sampling_rate as u64
                    / 60) as u32
            }
            None => {
                (cycle * TempoValue::default().as_u16() as u64 * Duration::TICK_RESOLUTION as u64
                    / sampling_rate as u64
                    / 60) as u32
            }
        }
    }

    /// Converts an accumulated tick to the actual tick position within a chunk.
    ///
    /// This accounts for repeat structures where the same musical section
    /// may be played multiple times.
    ///
    /// # Arguments
    ///
    /// * `tick` - The accumulated tick position.
    ///
    /// # Returns
    ///
    /// The actual tick position within the original musical structure.
    pub fn accum_tick_to_tick(&self, tick: AccumTick) -> u32 {
        match self.chunks.just_before(tick).next() {
            Some((at_tick, chunk)) => chunk.start_tick() + (tick - at_tick),
            None => tick,
        }
    }
}

/// Collection of MIDI events organized by accumulated tick position.
///
/// This structure represents the complete MIDI event timeline for a piece
/// of music, including all repeats expanded into a linear sequence.
#[derive(Clone)]
pub struct MidiEvents {
    /// Map of accumulated tick positions to MIDI events occurring at that time.
    pub events: BTreeMap<AccumTick, Vec<MidiSrc>>,
    
    /// Tempo changes indexed by accumulated tick position.
    pub tempo_table: Store<AccumTick, TempoValue, ()>,
    
    /// Chunks representing the structure of repeats in the music.
    pub chunks: Store<AccumTick, Chunk, ()>,
}

impl MidiEvents {
    /// Creates a new `MidiEvents` collection from the given chunks.
    ///
    /// # Arguments
    ///
    /// * `chunks` - The repeat structure chunks for the music.
    pub fn new(chunks: &[Chunk]) -> Self {
        Self {
            events: BTreeMap::new(),
            tempo_table: Store::new(false),
            chunks: Chunk::by_accum_tick(chunks),
        }
    }

    /// Adds a MIDI event at the specified accumulated tick position.
    ///
    /// If multiple events occur at the same tick, they are stored in a vector.
    ///
    /// # Arguments
    ///
    /// * `tick` - The accumulated tick position.
    /// * `m` - The MIDI event to add.
    pub fn add_midi_event(&mut self, tick: AccumTick, m: MidiSrc) {
        match self.events.get_mut(&tick) {
            Some(found) => {
                found.push(m);
            }
            None => {
                self.events.insert(tick, vec![m]);
            }
        };
    }

    /// Adds a tempo change at the specified accumulated tick position.
    ///
    /// # Arguments
    ///
    /// * `tick` - The accumulated tick position.
    /// * `tempo` - The new tempo value.
    pub fn add_tempo(&mut self, tick: AccumTick, tempo: TempoValue) {
        self.tempo_table.add(tick, tempo, ());
    }

    /// Creates a mapping from accumulated ticks to audio cycles.
    ///
    /// This is used to convert musical time (ticks) to audio time (cycles).
    ///
    /// # Arguments
    ///
    /// * `sampling_rate` - The audio sampling rate (e.g., 48000 Hz).
    /// * `ticks_per_quarter` - The number of ticks per quarter note.
    ///
    /// # Returns
    ///
    /// A store mapping accumulated ticks to (tempo, cycle) pairs.
    pub fn cycles_by_accum_tick(
        &self,
        sampling_rate: u32,
        ticks_per_quarter: u32,
    ) -> Store<AccumTick, (TempoValue, u64), ()> {
        let mut cycles: u64 = 0;
        let mut buf = Store::with_capacity(self.tempo_table.len(), false);
        let mut prev_tick: AccumTick = 0;
        let mut prev_tempo: u16 = TempoValue::default().as_u16();

        for (tick, tempo) in self.tempo_table.iter() {
            cycles += (tick - prev_tick) as u64 * sampling_rate as u64 * 60
                / prev_tempo as u64
                / ticks_per_quarter as u64;
            buf.add(*tick, (*tempo, cycles), ());
            prev_tick = *tick;
            prev_tempo = tempo.as_u16();
        }

        buf
    }

    /// Converts an accumulated tick position to an audio cycle number.
    ///
    /// # Arguments
    ///
    /// * `finder` - A finder for looking up tempo changes.
    /// * `tick` - The accumulated tick position.
    /// * `sampling_rate` - The audio sampling rate.
    /// * `ticks_per_quarter` - The number of ticks per quarter note.
    ///
    /// # Returns
    ///
    /// The audio cycle number corresponding to the given tick.
    pub fn accum_tick_to_cycle(cycles_by_tick: &Store<AccumTick, (TempoValue, u64), ()>, tick: AccumTick, sampling_rate: u32, ticks_per_quarter: u32) -> u64 {
        match cycles_by_tick.just_before(tick).next() {
            Some((t, (tempo, cycles))) =>
                *cycles + Self::tick_to_cycle(tick - *t, sampling_rate, tempo.as_u16(), ticks_per_quarter),
            None =>
                Self::tick_to_cycle(tick, sampling_rate, TempoValue::default().as_u16(), ticks_per_quarter),
        }
    }

    /// Converts a tick duration to audio cycles at a given tempo.
    ///
    /// # Arguments
    ///
    /// * `tick` - The tick duration.
    /// * `sampling_rate` - The audio sampling rate.
    /// * `tempo` - The tempo in BPM.
    /// * `ticks_per_quarter` - The number of ticks per quarter note.
    ///
    /// # Returns
    ///
    /// The number of audio cycles.
    pub fn tick_to_cycle(tick: u32, sampling_rate: u32, tempo: u16, ticks_per_quarter: u32) -> u64 {
        tick as u64 * sampling_rate as u64 * 60
            / tempo as u64
            / ticks_per_quarter as u64
    }

    /// Converts this `MidiEvents` to `PlayData` for real-time playback.
    ///
    /// This method transforms the tick-based event timeline into a cycle-based
    /// timeline suitable for audio playback.
    ///
    /// # Arguments
    ///
    /// * `cycles_by_tick` - Mapping from ticks to cycles.
    /// * `sampling_rate` - The audio sampling rate.
    /// * `ticks_per_quarter` - The number of ticks per quarter note.
    ///
    /// # Returns
    ///
    /// A `PlayData` structure ready for real-time playback.
    pub fn to_play_data(self, cycles_by_tick: Store<AccumTick, (TempoValue, u64), ()>, sampling_rate: u32, ticks_per_quarter: u32) -> PlayData {
        let mut midi_data = Store::new(false);
        let mut table_for_tracking = Store::new(false);

        for (tick, events) in self.events.iter() {
            let c = Self::accum_tick_to_cycle(&cycles_by_tick, *tick, sampling_rate, ticks_per_quarter);
            for e in MidiSrc::in_playback_order(events) {
                let mut midi = vec![];
                e.render_to(&mut midi);

                midi_data.replace_mut(&c, (), |found: Option<&mut Vec<Vec<u8>>>| match found {
                    Some(current_midi_data) => {
                        current_midi_data.push(midi);
                        None
                    }
                    None => Some(vec![midi]),
                });
            }
        }

        for (tick, tempo) in self.tempo_table.iter() {
            let c = Self::accum_tick_to_cycle(&cycles_by_tick, *tick, sampling_rate, ticks_per_quarter);
            table_for_tracking.add(c, (*tick, *tempo), ());
        }

        PlayData {
            midi_data,
            table_for_tracking,
            chunks: self.chunks,
        }
    }

//    fn play_start_cycle(&self, play_start_tick: PlayStartTick) -> u64 {
//
//    }
}

pub(crate) struct MidiReporter {
    key: Key,
    accidental: HashMap<(Solfa, Octave), SharpFlat>,
}

impl MidiReporter {
    pub(crate) fn new(key: Key) -> Self {
        Self {
            key,
            accidental: HashMap::new(),
        }
    }
    
    /// Resolves the actual pitch of a note, considering accidentals and key signature.
    /// This is the same logic used in `on_note` but returns only the pitch.
    pub(crate) fn resolve_pitch(&mut self, note: &Note) -> Pitch {
        let base_pitch = note.pitch;
        let sharp_flat = base_pitch.sharp_flat();

        if sharp_flat == SharpFlat::Null {
            match self
                .accidental
                .get(&(base_pitch.solfa(), base_pitch.octave()))
            {
                None => base_pitch.apply_key(self.key).unwrap_or(base_pitch),
                Some(sharp_flat) => {
                    Pitch::value_of(base_pitch.solfa(), base_pitch.octave(), *sharp_flat)
                        .unwrap_or(base_pitch)
                }
            }
        } else {
            self.accidental.insert(
                (base_pitch.solfa(), base_pitch.octave()),
                base_pitch.sharp_flat(),
            );
            base_pitch
        }
    }

    fn on_note(&mut self, note: Note) -> Vec<(u32, MidiSrc)> {
        let base_pitch = note.pitch;
        let sharp_flat = base_pitch.sharp_flat();

        fn create_event(note: &Note, pitch: Pitch) -> Vec<(u32, MidiSrc)> {
            let mut ret = Vec::with_capacity(2);

            if !note.tied {
                ret.push((
                    note.start_tick(),
                    MidiSrc::NoteOn {
                        pitch,
                        velocity: note.velocity(),
                        channel: note.channel,
                    },
                ));
            }

            if !note.tie {
                ret.push((
                    note.start_tick() + note.tick_len(),
                    MidiSrc::NoteOff {
                        pitch,
                        channel: note.channel,
                    },
                ));
            }

            ret
        }

        if sharp_flat == SharpFlat::Null {
            let pitch = match self
                .accidental
                .get(&(base_pitch.solfa(), base_pitch.octave()))
            {
                None => base_pitch.apply_key(self.key).unwrap_or(base_pitch),
                Some(sharp_flat) => {
                    Pitch::value_of(base_pitch.solfa(), base_pitch.octave(), *sharp_flat)
                        .unwrap_or(base_pitch)
                }
            };
            create_event(&note, pitch)
        } else {
            self.accidental.insert(
                (base_pitch.solfa(), base_pitch.octave()),
                base_pitch.sharp_flat(),
            );
            create_event(&note, base_pitch)
        }
    }

    fn on_dumper(&mut self, dumper: CtrlChg) -> Vec<(u32, MidiSrc)> {
        vec![(
            dumper.start_tick,
            MidiSrc::CtrlChg {
                channel: dumper.channel,
                number: 64,
                velocity: dumper.velocity,
            },
        )]
    }

    fn on_soft(&mut self, dumper: CtrlChg) -> Vec<(u32, MidiSrc)> {
        vec![(
            dumper.start_tick,
            MidiSrc::CtrlChg {
                channel: dumper.channel,
                number: 67,
                velocity: dumper.velocity,
            },
        )]
    }
}

pub(crate) fn create_key_table(
  top_key: Key,
  bar_repo: &Store<u32, Bar, ModelChangeMetadata>,
) -> Store<u32, Key, ()> {
  let mut key_table: Store<u32, Key, ()> = Store::new(false);
  key_table.add(0, top_key, ());
  
  for (tick, bar) in bar_repo.iter() {
    if let Some(key) = bar.key {
      key_table.add(*tick, key, ());
    }
  }
  
  key_table
}

fn notes_by_base_start_tick(
  note_repo: &BagStore<u32, Rc<Note>, ModelChangeMetadata>,
) -> BagStore<u32, Rc<Note>, ()> {
  let mut notes = BagStore::new(false);
  
  for (_, note) in note_repo.iter() {
    notes.add(note.base_start_tick, note.clone(), ());
  }
  
  notes
}

/// Creates MIDI events from a musical project.
///
/// This is the main function that converts a high-level musical representation
/// (notes, bars, tempo changes, etc.) into a timeline of MIDI events ready for
/// playback or export.
///
/// # Arguments
///
/// * `top_rhythm` - The initial time signature.
/// * `top_key` - The initial key signature.
/// * `note_repo` - Repository of all notes in the piece.
/// * `bar_repo` - Repository of all bars (measures) with their properties.
/// * `tempo_repo` - Repository of tempo changes.
/// * `dumper_repo` - Repository of damper pedal (sustain) events.
/// * `soft_repo` - Repository of soft pedal events.
///
/// # Returns
///
/// - `Ok((MidiEvents, Vec<RenderRegionWarning>))` - The generated MIDI events and any warnings.
/// - `Err(Report<RenderRegionError>)` - If there's an error in the repeat structure.
///
/// # Examples
///
/// ```no_run
/// # use klavier_core::midi_events::create_midi_events;
/// # use klavier_core::rhythm::Rhythm;
/// # use klavier_core::key::Key;
/// # use klavier_helper::bag_store::BagStore;
/// # use klavier_helper::store::Store;
/// let (events, warnings) = create_midi_events(
///     Rhythm::new(4, 4),
///     Key::NONE,
///     &BagStore::new(false),
///     &Store::new(false),
///     &Store::new(false),
///     &Store::new(false),
///     &Store::new(false),
/// ).unwrap();
/// ```
pub fn create_midi_events(
    top_rhythm: Rhythm,
    top_key: Key,
    note_repo: &BagStore<u32, Rc<Note>, ModelChangeMetadata>,
    bar_repo: &Store<u32, Bar, ModelChangeMetadata>,
    tempo_repo: &Store<u32, Tempo, ModelChangeMetadata>,
    dumper_repo: &Store<u32, CtrlChg, ModelChangeMetadata>,
    soft_repo: &Store<u32, CtrlChg, ModelChangeMetadata>,
) -> Result<(MidiEvents, Vec<RenderRegionWarning>), Report<RenderRegionError>> {
    let key_table = create_key_table(top_key, bar_repo);
    let notes_by_base_start_tick = notes_by_base_start_tick(note_repo);

    let (region, warnings) = render_region(top_rhythm, bar_repo.iter().map(|(_, bar)| bar))?;
    let imaginary_top_bar = vec![(
        0,
        Bar::new(0, Some(top_rhythm), Some(top_key), repeat_set!()),
    )];
    let imaginary_empty_bar = vec![];
    let imaginary_bottom_bar: Vec<(u32, Bar)> =
        vec![(u32::MAX, Bar::new(u32::MAX, None, None, repeat_set!()))];
    let mut offset: u32 = 0;

    let chunks = region.to_chunks();
    let mut events = MidiEvents::new(&chunks);
    for chunk in chunks.iter() {
        events.add_tempo(
            offset,
            tempo_at(chunk.start_tick(), tempo_repo),
        );

        let (_size, bars) = bar_repo.range(chunk.start_tick()..=chunk.end_tick());
        let top_bars: &Vec<(u32, Bar)> = match bars.first() {
            Some((_idx, top_bar)) => {
                if top_bar.start_tick != 0 {
                    &imaginary_top_bar
                } else {
                    &imaginary_empty_bar
                }
            }
            None => &imaginary_top_bar,
        };
        
        let bottom_bars: &Vec<(u32, Bar)> = match bars.last() {
            Some((_idx, last_bar)) => {
                if last_bar.start_tick < chunk.end_tick() {
                    &imaginary_bottom_bar
                } else {
                    &imaginary_empty_bar
                }
            }
            None => &imaginary_bottom_bar,
        };
        
        let mut bar_itr = top_bars
            .iter()
            .chain(bars.iter())
            .chain(bottom_bars.iter())
            .peekable();
        
        let mut notes = notes_by_base_start_tick
            .range(chunk.start_tick()..chunk.end_tick())
            .peekable();
        let (_idx, dumpers) = dumper_repo.range(chunk.start_tick()..chunk.end_tick());
        let mut dumpers = dumpers.iter().peekable();
        let (_idx, softs) = soft_repo.range(chunk.start_tick()..chunk.end_tick());
        let mut softs = softs.iter().peekable();
        
        for (bar_from, bar_to) in sliding(&mut bar_itr) {
            let mut key = *key_table
                .just_before(bar_from.1.start_tick())
                .next()
                .map(|(_tick, key)| key)
                .unwrap_or(&top_key);

            if let Some(new_key) = bar_from.1.key {
                key = new_key;
            }
            let mut midi_reporter = MidiReporter::new(key);
            
            while let Some((_tick, note)) = notes.next_if(|(_tick, note)| {
                bar_from.0 <= note.base_start_tick && note.base_start_tick < bar_to.0
            }) {
                for (tick, midi_src) in midi_reporter.on_note((**note).clone()).iter() {
                    events.add_midi_event(tick + offset - chunk.start_tick(), *midi_src);
                }
            }
            
            while let Some((_tick, dumper)) = dumpers.next_if(|(_tick, dumper)| {
                bar_from.0 <= dumper.start_tick && dumper.start_tick < bar_to.0
            }) {
                for (tick, midi_src) in midi_reporter.on_dumper(*dumper).iter() {
                    events.add_midi_event(tick + offset - chunk.start_tick(), *midi_src);
                }
            }
            
            while let Some((_tick, soft)) = softs.next_if(|(_tick, dumper)| {
                bar_from.0 <= dumper.start_tick && dumper.start_tick < bar_to.0
            }) {
                for (tick, midi_src) in midi_reporter.on_soft(*soft).iter() {
                    events.add_midi_event(tick + offset - chunk.start_tick(), *midi_src);
                }
            }
        }
        
        let (_, tempos) = tempo_repo.range(chunk.start_tick()..chunk.end_tick());
        for (tick, tempo) in tempos.iter() {
            events.add_tempo((tick - chunk.start_tick()) + offset, tempo.value);
        }
        
        if chunk.end_tick() != u32::MAX {
            offset += chunk.len();
        }
    }
    
    Ok((events, warnings))
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;
    use klavier_helper::{bag_store::BagStore, store::Store};
    use super::create_midi_events;
    use crate::{bar::{Bar, Repeat, RepeatSet}, duration::Duration, key::Key, midi_events::MidiSrc, note::Note, octave::Octave, pitch::Pitch, project::ModelChangeMetadata, repeat_set, rhythm::Rhythm, sharp_flat::SharpFlat, solfa::Solfa, tempo::{Tempo, TempoValue}, trimmer::Trimmer, velocity::Velocity};

    #[test]
    fn playback_groups_note_offs_before_note_ons_and_controls_at_each_tick() {
        use crate::{channel::Channel, repeat::Chunk};
        use super::MidiEvents;

        let mut events = MidiEvents::new(&[Chunk::new(0, u32::MAX)]);
        let channel = Channel::default();
        let pitch = Pitch::new(Solfa::C, Octave::Oct3, SharpFlat::Null);
        let on = |solfa| MidiSrc::NoteOn {
            channel, pitch: Pitch::new(solfa, Octave::Oct3, SharpFlat::Null),
            velocity: Velocity::new(90),
        };
        // Deliberately interleave every event class, including a same-pitch retrigger.
        events.add_midi_event(120, MidiSrc::CtrlChg { channel, number: 64, velocity: Velocity::new(127) });
        events.add_midi_event(120, on(Solfa::C));
        events.add_midi_event(120, MidiSrc::NoteOff { channel, pitch });
        events.add_midi_event(120, MidiSrc::CtrlChg { channel, number: 67, velocity: Velocity::new(63) });
        events.add_midi_event(120, on(Solfa::E));
        events.add_midi_event(120, MidiSrc::NoteOn {
            channel, pitch: Pitch::new(Solfa::G, Octave::Oct3, SharpFlat::Null), velocity: Velocity::new(0),
        });
        let cycles = events.cycles_by_accum_tick(1_000_000, 240);
        let data = events.to_play_data(cycles, 1_000_000, 240);
        assert_eq!(data.midi_data[0].1, vec![
            vec![0x90, 60, 0], vec![0x90, 67, 0],
            vec![0x90, 60, 90], vec![0x90, 64, 90],
            vec![0xB0, 64, 127], vec![0xB0, 67, 63],
        ]);
    }

    #[test]
    fn playback_order_does_not_reorder_distinct_ticks_rounded_to_the_same_cycle() {
        use crate::{channel::Channel, repeat::Chunk};
        use super::MidiEvents;

        let mut events = MidiEvents::new(&[Chunk::new(0, u32::MAX)]);
        let channel = Channel::default();
        let pitch = Pitch::default();
        events.add_midi_event(1, MidiSrc::NoteOn { channel, pitch, velocity: Velocity::new(90) });
        events.add_midi_event(2, MidiSrc::NoteOff { channel, pitch });
        let cycles = events.cycles_by_accum_tick(1, 240);
        let data = events.to_play_data(cycles, 1, 240);
        assert_eq!(data.midi_data.len(), 1);
        assert_eq!(data.midi_data[0].1, vec![vec![0x90, pitch.value(), 90], vec![0x90, pitch.value(), 0]]);
    }

    #[test]
    fn empty() {
        let (events, _warnings) = create_midi_events(
            Rhythm::new(4, 4),
            Key::NONE,
            &BagStore::new(false),
            &Store::new(false),
            &Store::new(false),
            &Store::new(false),
            &Store::new(false),
        )
        .unwrap();
        assert_eq!(events.events.len(), 0);
    }

    #[test]
    fn apply_tune_key() {
        let mut note_repo = BagStore::new(false);
        let note0 = Rc::new(Note {
            base_start_tick: 100,
            pitch: Pitch::new(Solfa::A, Octave::Oct4, SharpFlat::Null),
            ..Default::default()
        });
        note_repo.add(
            note0.start_tick(),
            note0.clone(),
            ModelChangeMetadata::default(),
        );

        let note1 = Rc::new(Note {
            base_start_tick: 200,
            pitch: Pitch::new(Solfa::B, Octave::Oct4, SharpFlat::Sharp),
            ..Default::default()
        });
        note_repo.add(
            note1.start_tick(),
            note1.clone(),
            ModelChangeMetadata::default(),
        );

        let note2 = Rc::new(Note {
            base_start_tick: 300,
            pitch: Pitch::new(Solfa::B, Octave::Oct4, SharpFlat::Null),
            start_tick_trimmer: Trimmer::new(-5, -10, 0, 0),
            ..Default::default()
        });
        note_repo.add(
            note2.start_tick(),
            note2.clone(),
            ModelChangeMetadata::default(),
        );

        let (events, _warnings) = create_midi_events(
            Rhythm::new(4, 4),
            Key::FLAT_1,
            &note_repo,
            &Store::new(false),
            &Store::new(false),
            &Store::new(false),
            &Store::new(false),
        )
        .unwrap();
        assert_eq!(events.events.len(), 6);
        assert_eq!(
            events.events.get(&100).unwrap(),
            &vec![MidiSrc::NoteOn {
                pitch: note0.pitch,
                velocity: note0.velocity(),
                channel: Default::default()
            }]
        );
        assert_eq!(
            events
                .events
                .get(&(100 + note0.duration.tick_length()))
                .unwrap(),
            &vec![MidiSrc::NoteOff {
                pitch: note0.pitch,
                channel: Default::default()
            }]
        );
        assert_eq!(
            events.events.get(&200).unwrap(),
            &vec![MidiSrc::NoteOn {
                pitch: Pitch::new(Solfa::B, Octave::Oct4, SharpFlat::Sharp),
                velocity: note1.velocity(),
                channel: Default::default()
            }]
        );
        assert_eq!(
            events
                .events
                .get(&(200 + note1.duration.tick_length()))
                .unwrap(),
            &vec![MidiSrc::NoteOff {
                pitch: note1.pitch,
                channel: Default::default()
            }]
        );
        assert_eq!(
            events.events.get(&(300 - 5 - 10)).unwrap(),
            &vec![MidiSrc::NoteOn {
                pitch: Pitch::new(Solfa::B, Octave::Oct4, SharpFlat::Sharp),
                velocity: note2.velocity(),
                channel: Default::default()
            }]
        );
        assert_eq!(
            events
                .events
                .get(&(300 - 5 - 10 + note2.duration.tick_length()))
                .unwrap(),
            &vec![MidiSrc::NoteOff {
                pitch: Pitch::new(Solfa::B, Octave::Oct4, SharpFlat::Sharp),
                channel: Default::default()
            }]
        );
    }

    #[test]
    fn at_same_tick() {
        let mut note_repo = BagStore::new(false);
        let note0 = Rc::new(Note {
            base_start_tick: 100,
            pitch: Pitch::new(Solfa::A, Octave::Oct4, SharpFlat::Null),
            ..Default::default()
        });
        note_repo.add(
            note0.start_tick(),
            note0.clone(),
            ModelChangeMetadata::default(),
        );

        let note1 = Rc::new(Note {
            base_start_tick: 100,
            pitch: Pitch::new(Solfa::B, Octave::Oct4, SharpFlat::Sharp),
            ..Default::default()
        });
        note_repo.add(
            note1.start_tick(),
            note1.clone(),
            ModelChangeMetadata::default(),
        );

        let (events, _warnings) = create_midi_events(
            Rhythm::new(4, 4),
            Key::FLAT_1,
            &note_repo,
            &Store::new(false),
            &Store::new(false),
            &Store::new(false),
            &Store::new(false),
        )
        .unwrap();
        assert_eq!(events.events.len(), 2);
        assert_eq!(
            events.events.get(&100).unwrap(),
            &vec![
                MidiSrc::NoteOn {
                    pitch: note0.pitch,
                    velocity: note0.velocity(),
                    channel: Default::default()
                },
                MidiSrc::NoteOn {
                    pitch: note1.pitch,
                    velocity: note1.velocity(),
                    channel: Default::default()
                },
            ]
        );
        assert_eq!(
            events
                .events
                .get(&(100 + note0.duration.tick_length()))
                .unwrap(),
            &vec![
                MidiSrc::NoteOff {
                    pitch: note0.pitch,
                    channel: Default::default()
                },
                MidiSrc::NoteOff {
                    pitch: note1.pitch,
                    channel: Default::default()
                },
            ]
        );

        let cycles_by_tick = events.cycles_by_accum_tick(48000, Duration::TICK_RESOLUTION as u32);
        let play_data = events.to_play_data(cycles_by_tick, 48000, 240);
        let midi_data = &play_data.midi_data;
        assert_eq!(midi_data.len(), 2);

        let cycle = 100 * 48000 * 60 / 120 / 240;
        assert_eq!(
            midi_data[0],
            (
                cycle,
                vec![
                    vec![
                        0x90,
                        Pitch::new(Solfa::A, Octave::Oct4, SharpFlat::Null).value(),
                        Velocity::default().as_u8()
                    ],
                    vec![
                        0x90,
                        Pitch::new(Solfa::B, Octave::Oct4, SharpFlat::Sharp).value(),
                        Velocity::default().as_u8()
                    ],
                ]
            )
        );
        assert_eq!(play_data.cycle_to_tick(cycle, 48000), 100);

        let cycle = ((100 + note0.duration.tick_length()) * 48000 * 60 / 120 / 240) as u64;
        assert_eq!(
            midi_data[1],
            (
                cycle,
                vec![
                    vec![
                        0x90,
                        Pitch::new(Solfa::A, Octave::Oct4, SharpFlat::Null).value(),
                        0
                    ],
                    vec![
                        0x90,
                        Pitch::new(Solfa::B, Octave::Oct4, SharpFlat::Sharp).value(),
                        0
                    ]
                ]
            )
        );
        assert_eq!(play_data.cycle_to_tick(cycle, 48000), 340);
    }

    #[test]
    fn one_bar() {
        let mut note_repo = BagStore::new(false);
        let note0 = Rc::new(Note {
            base_start_tick: 100,
            pitch: Pitch::new(Solfa::A, Octave::Oct4, SharpFlat::Null),
            ..Default::default()
        });
        note_repo.add(
            note0.start_tick(),
            note0.clone(),
            ModelChangeMetadata::default(),
        );

        let note1 = Rc::new(Note {
            base_start_tick: 200,
            pitch: Pitch::new(Solfa::B, Octave::Oct4, SharpFlat::Sharp),
            ..Default::default()
        });
        note_repo.add(
            note1.start_tick(),
            note1.clone(),
            ModelChangeMetadata::default(),
        );

        let note2 = Rc::new(Note {
            base_start_tick: 300,
            pitch: Pitch::new(Solfa::B, Octave::Oct4, SharpFlat::Null),
            start_tick_trimmer: Trimmer::new(-5, -10, 0, 0),
            ..Default::default()
        });
        note_repo.add(
            note2.start_tick(),
            note2.clone(),
            ModelChangeMetadata::default(),
        );

        let mut bar_repo: Store<u32, Bar, ModelChangeMetadata> = Store::new(false);
        bar_repo.add(
            300,
            Bar::new(300, None, Some(Key::FLAT_1), repeat_set!()),
            ModelChangeMetadata::default(),
        );

        let (events, _warnings) = create_midi_events(
            Rhythm::new(4, 4),
            Key::SHARP_1,
            &note_repo,
            &bar_repo,
            &Store::new(false),
            &Store::new(false),
            &Store::new(false),
        )
        .unwrap();
        assert_eq!(events.events.len(), 6);
        assert_eq!(
            events.events.get(&100).unwrap(),
            &vec![MidiSrc::NoteOn {
                pitch: note0.pitch,
                velocity: note0.velocity(),
                channel: Default::default()
            }]
        );
        assert_eq!(
            events
                .events
                .get(&(100 + note0.duration.tick_length()))
                .unwrap(),
            &vec![MidiSrc::NoteOff {
                pitch: note0.pitch,
                channel: Default::default()
            }]
        );
        assert_eq!(
            events.events.get(&200).unwrap(),
            &vec![MidiSrc::NoteOn {
                pitch: Pitch::new(Solfa::B, Octave::Oct4, SharpFlat::Sharp),
                velocity: note1.velocity(),
                channel: Default::default()
            }]
        );
        assert_eq!(
            events
                .events
                .get(&(200 + note1.duration.tick_length()))
                .unwrap(),
            &vec![MidiSrc::NoteOff {
                pitch: Pitch::new(Solfa::B, Octave::Oct4, SharpFlat::Sharp),
                channel: Default::default()
            }]
        );
        assert_eq!(
            events.events.get(&(300 - 5 - 10)).unwrap(),
            &vec![MidiSrc::NoteOn {
                pitch: Pitch::new(Solfa::B, Octave::Oct4, SharpFlat::Flat),
                velocity: note2.velocity(),
                channel: Default::default()
            }]
        );
        assert_eq!(
            events
                .events
                .get(&(300 - 5 - 10 + note2.duration.tick_length()))
                .unwrap(),
            &vec![MidiSrc::NoteOff {
                pitch: Pitch::new(Solfa::B, Octave::Oct4, SharpFlat::Flat),
                channel: Default::default()
            }]
        );
    }

    #[test]
    fn with_repeat() {
        let mut note_repo = BagStore::new(false);
        let note0 = Rc::new(Note {
            base_start_tick: 100,
            pitch: Pitch::new(Solfa::A, Octave::Oct4, SharpFlat::Null),
            ..Default::default()
        });
        note_repo.add(
            note0.start_tick(),
            note0.clone(),
            ModelChangeMetadata::default(),
        );

        let note1 = Rc::new(Note {
            base_start_tick: 200,
            pitch: Pitch::new(Solfa::B, Octave::Oct4, SharpFlat::Sharp),
            start_tick_trimmer: Trimmer::new(-1, 0, 0, 0),
            ..Default::default()
        });
        note_repo.add(
            note1.start_tick(),
            note1.clone(),
            ModelChangeMetadata::default(),
        );

        let note2 = Rc::new(Note {
            base_start_tick: 300,
            pitch: Pitch::new(Solfa::B, Octave::Oct4, SharpFlat::Null),
            start_tick_trimmer: Trimmer::new(-5, -10, 0, 0),
            ..Default::default()
        });
        note_repo.add(
            note2.start_tick(),
            note2.clone(),
            ModelChangeMetadata::default(),
        );

        let mut bar_repo: Store<u32, Bar, ModelChangeMetadata> = Store::new(false);
        bar_repo.add(
            200,
            Bar::new(200, None, Some(Key::FLAT_1), repeat_set!(Repeat::End)),
            ModelChangeMetadata::default(),
        );

        let (events, _warnings) = create_midi_events(
            Rhythm::new(4, 4),
            Key::SHARP_1,
            &note_repo,
            &bar_repo,
            &Store::new(false),
            &Store::new(false),
            &Store::new(false),
        )
        .unwrap();
        assert_eq!(events.events.len(), 8);
        assert_eq!(
            events.events.get(&100).unwrap(),
            &vec![MidiSrc::NoteOn {
                pitch: note0.pitch,
                velocity: note0.velocity(),
                channel: Default::default()
            }]
        );
        assert_eq!(
            events
                .events
                .get(&(100 + note0.duration.tick_length()))
                .unwrap(),
            &vec![MidiSrc::NoteOff {
                pitch: note0.pitch,
                channel: Default::default()
            }]
        );
        assert_eq!(
            events.events.get(&300).unwrap(),
            &vec![MidiSrc::NoteOn {
                pitch: note0.pitch,
                velocity: note0.velocity(),
                channel: Default::default()
            }]
        );
        assert_eq!(
            events
                .events
                .get(&(300 + note0.duration.tick_length()))
                .unwrap(),
            &vec![MidiSrc::NoteOff {
                pitch: note0.pitch,
                channel: Default::default()
            }]
        );
        assert_eq!(
            events.events.get(&(400 - 1)).unwrap(),
            &vec![MidiSrc::NoteOn {
                pitch: note1.pitch,
                velocity: note1.velocity(),
                channel: Default::default()
            }]
        );
        assert_eq!(
            events
                .events
                .get(&(400 - 1 + note1.duration.tick_length()))
                .unwrap(),
            &vec![MidiSrc::NoteOff {
                pitch: note1.pitch,
                channel: Default::default()
            }]
        );
        assert_eq!(
            events.events.get(&(500 - 5 - 10)).unwrap(),
            &vec![MidiSrc::NoteOn {
                pitch: Pitch::new(Solfa::B, Octave::Oct4, SharpFlat::Sharp),
                velocity: note2.velocity(),
                channel: Default::default()
            }]
        );
        assert_eq!(
            events
                .events
                .get(&(500 - 5 - 10 + note2.duration.tick_length()))
                .unwrap(),
            &vec![MidiSrc::NoteOff {
                pitch: Pitch::new(Solfa::B, Octave::Oct4, SharpFlat::Sharp),
                channel: Default::default()
            }]
        );
    }

    //      0    100  200  300  400 480 560   720        960
    //      V    V    V    V    V  :|   V     V          |
    //      <-- note0 --><--note1--><--note2--><--note3-->
    // tempo|120                |30     120
    #[test]
    fn repeat_and_tempo() {
        let mut note_repo = BagStore::new(false);
        let mut bar_repo: Store<u32, Bar, ModelChangeMetadata> = Store::new(false);
        let mut tempo_repo = Store::new(false);

        let note0 = Rc::new(Note {
            base_start_tick: 0, pitch: Pitch::new(Solfa::F, Octave::Oct4, SharpFlat::Null), ..Default::default()
        });
        note_repo.add(
            note0.start_tick(), note0.clone(), ModelChangeMetadata::default(),
        );

        let note1 = Rc::new(Note {
            base_start_tick: 240, pitch: Pitch::new(Solfa::F, Octave::Oct4, SharpFlat::Null), ..Default::default()
        });
        note_repo.add(
            note1.start_tick(), note1.clone(), ModelChangeMetadata::default(),
        );

        let note2 = Rc::new(Note {
            base_start_tick: 480, pitch: Pitch::new(Solfa::F, Octave::Oct4, SharpFlat::Null), ..Default::default()
        });
        note_repo.add(
            note2.start_tick(), note2.clone(), ModelChangeMetadata::default(),
        );

        let note3 = Rc::new(Note {
            base_start_tick: 720, pitch: Pitch::new(Solfa::F, Octave::Oct4, SharpFlat::Null), ..Default::default()
        });
        note_repo.add(
            note3.start_tick(), note3.clone(), ModelChangeMetadata::default(),
        );

        tempo_repo.add(400, Tempo::new(400, 30), ModelChangeMetadata::default());
        tempo_repo.add(560, Tempo::new(560, 120), ModelChangeMetadata::default());

        bar_repo.add(
            480,
            Bar::new(480, None, None, repeat_set!(Repeat::End)),
            ModelChangeMetadata::default(),
        );

        bar_repo.add(
            960,
            Bar::new(960, None, None, repeat_set!()),
            ModelChangeMetadata::default(),
        );

        let (events, _warnings) = create_midi_events(
            Rhythm::new(2, 4),
            Key::SHARP_1,
            &note_repo,
            &bar_repo,
            &tempo_repo,
            &Store::new(false),
            &Store::new(false),
        ).unwrap();

        let cycles_by_tick = events.cycles_by_accum_tick(48000, Duration::TICK_RESOLUTION as u32);
        let play_data = events.to_play_data(cycles_by_tick, 48000, 240);
        let midi_data = &play_data.midi_data;

        // tick: 400, cycle = 40000
        // tick: 480, cycle = 40000 + 32000 = 72000
        // tick: 720, cycle = 72000 + 240*48000*60/120/240 = 96000
        // tick: 960, cycle = 96000 + (240-80)*48000*60/120/240 + 80*48000*60/30/240 = 144000
        // tick: 1040, cycle = 144000 + 80*48000*60/30/240 = 176000
        // tick: 1200, cycle = 176000 + (240-80)*48000*60/120/240 = 192000
        // tick: 1440, cycle = 192000 + 240*48000*60/120/240 = 216000

        let cycle = 0; // * 48000 * 60 / 120 / 240;
        assert_eq!(
            midi_data[0],
            (
                cycle,
                vec![vec![
                    0x90, Pitch::new(Solfa::F, Octave::Oct4, SharpFlat::Sharp).value(), Velocity::default().as_u8()
                ]]
            )
        );
        assert_eq!(play_data.cycle_to_tick(cycle, 48000), 0);

        let cycle = 240 * 48000 * 60 / 120 / 240;
        assert_eq!(
            midi_data[1],
            (
                cycle,
                vec![vec![
                    0x90, Pitch::new(Solfa::F, Octave::Oct4, SharpFlat::Sharp).value(), 0
                ], vec![
                    0x90, Pitch::new(Solfa::F, Octave::Oct4, SharpFlat::Sharp).value(), Velocity::default().as_u8()
                ]]
            )
        );
        assert_eq!(play_data.cycle_to_tick(cycle, 48000), 240);

        let cycle = 400 * 48000 * 60 / 120 / 240
             + 80 * 48000 * 60 / 30 / 240;
        assert_eq!(
            midi_data[2],
            (
                cycle,
                vec![vec![
                    0x90, Pitch::new(Solfa::F, Octave::Oct4, SharpFlat::Sharp).value(), 0
                ], vec![
                    0x90, Pitch::new(Solfa::F, Octave::Oct4, SharpFlat::Sharp).value(), Velocity::default().as_u8()
                ]]
            )
        );
        assert_eq!(play_data.cycle_to_tick(cycle, 48000), 480);

        let cycle = cycle
             + 240 * 48000 * 60 / 120 / 240;
        assert_eq!(
            midi_data[3],
            (
                cycle,
                vec![vec![
                    0x90, Pitch::new(Solfa::F, Octave::Oct4, SharpFlat::Sharp).value(), 0
                ], vec![
                    0x90, Pitch::new(Solfa::F, Octave::Oct4, SharpFlat::Sharp).value(), Velocity::default().as_u8()
                ]]
            )
        );
        assert_eq!(play_data.cycle_to_tick(cycle, 48000), 480 + 240);

        let cycle = cycle + (240-80)*48000*60/120/240 + 80*48000*60/30/240;
        assert_eq!(
            midi_data[4],
            (
                cycle,
                vec![vec![
                    0x90, Pitch::new(Solfa::F, Octave::Oct4, SharpFlat::Sharp).value(), 0
                ], vec![
                    0x90, Pitch::new(Solfa::F, Octave::Oct4, SharpFlat::Sharp).value(), Velocity::default().as_u8()
                ]]
            )
        );
        assert_eq!(play_data.cycle_to_tick(cycle, 48000), 960);

        let cycle = cycle + 80*48000*60/30/240 + (240-80)*48000*60/120/240;
        assert_eq!(
            midi_data[5],
            (
                cycle,
                vec![vec![
                    0x90, Pitch::new(Solfa::F, Octave::Oct4, SharpFlat::Sharp).value(), 0
                ], vec![
                    0x90, Pitch::new(Solfa::F, Octave::Oct4, SharpFlat::Sharp).value(), Velocity::default().as_u8()
                ]]
            )
        );
        assert_eq!(play_data.cycle_to_tick(cycle, 48000), 1200);

        let cycle = cycle + 240*48000*60/120/240;
        assert_eq!(
            midi_data[6],
            (
                cycle,
                vec![vec![
                    0x90, Pitch::new(Solfa::F, Octave::Oct4, SharpFlat::Sharp).value(), 0
                ]]
            )
        );
        assert_eq!(play_data.cycle_to_tick(cycle, 48000), 1440);
    }

    #[test]
    fn with_dc() {
        let mut note_repo = BagStore::new(false);
        let note0 = Rc::new(Note {
            base_start_tick: 100,
            pitch: Pitch::new(Solfa::F, Octave::Oct4, SharpFlat::Null),
            ..Default::default()
        });
        note_repo.add(
            note0.start_tick(),
            note0.clone(),
            ModelChangeMetadata::default(),
        );

        let note1 = Rc::new(Note {
            base_start_tick: 500,
            pitch: Pitch::new(Solfa::B, Octave::Oct4, SharpFlat::Sharp),
            ..Default::default()
        });
        note_repo.add(
            note1.start_tick(),
            note1.clone(),
            ModelChangeMetadata::default(),
        );

        let note2 = Rc::new(Note {
            base_start_tick: 600,
            pitch: Pitch::new(Solfa::B, Octave::Oct4, SharpFlat::Null),
            ..Default::default()
        });
        note_repo.add(
            note2.start_tick(),
            note2.clone(),
            ModelChangeMetadata::default(),
        );

        let mut bar_repo: Store<u32, Bar, ModelChangeMetadata> = Store::new(false);
        bar_repo.add(
            480,
            Bar::new(
                480,
                None,
                Some(Key::FLAT_1),
                repeat_set!(Repeat::End, Repeat::Fine),
            ),
            ModelChangeMetadata::default(),
        );
        bar_repo.add(
            960,
            Bar::new(960, None, None, repeat_set!(Repeat::Dc)),
            ModelChangeMetadata::default(),
        );

        let mut tempo_repo = Store::new(false);
        tempo_repo.add(200, Tempo::new(200, 300), ModelChangeMetadata::default());

        //      0    100  200  300 340 400   480 500  600      740   840 960
        //      V    V    V    V   V   V     :|  V    V        V     V   |D.C.
        //            <-- note0 -->               <-- note1 -->      V
        //                                             <-- note 2 -->
        // tempo|120      |300

        let (events, _warnings) = create_midi_events(
            Rhythm::new(2, 4),
            Key::SHARP_1,
            &note_repo,
            &bar_repo,
            &tempo_repo,
            &Store::new(false),
            &Store::new(false),
        )
        .unwrap();
        assert_eq!(events.events.len(), 10);
        assert_eq!(
            events.events.get(&100).unwrap(),
            &vec![MidiSrc::NoteOn {
                pitch: Pitch::new(Solfa::F, Octave::Oct4, SharpFlat::Sharp),
                velocity: note0.velocity(),
                channel: Default::default()
            }]
        );
        assert_eq!(
            events
                .events
                .get(&(100 + note0.duration.tick_length()))
                .unwrap(),
            &vec![MidiSrc::NoteOff {
                pitch: Pitch::new(Solfa::F, Octave::Oct4, SharpFlat::Sharp),
                channel: Default::default()
            }]
        );
        assert_eq!(
            events.events.get(&580).unwrap(),
            &vec![MidiSrc::NoteOn {
                pitch: Pitch::new(Solfa::F, Octave::Oct4, SharpFlat::Sharp),
                velocity: note0.velocity(),
                channel: Default::default()
            }]
        );
        assert_eq!(
            events
                .events
                .get(&(580 + note0.duration.tick_length()))
                .unwrap(),
            &vec![MidiSrc::NoteOff {
                pitch: Pitch::new(Solfa::F, Octave::Oct4, SharpFlat::Sharp),
                channel: Default::default()
            }]
        );
        assert_eq!(
            events.events.get(&980).unwrap(),
            &vec![MidiSrc::NoteOn {
                pitch: note1.pitch,
                velocity: note1.velocity(),
                channel: Default::default()
            }]
        );
        assert_eq!(
            events
                .events
                .get(&(980 + note1.duration.tick_length()))
                .unwrap(),
            &vec![MidiSrc::NoteOff {
                pitch: note1.pitch,
                channel: Default::default()
            }]
        );
        assert_eq!(
            events.events.get(&1080).unwrap(),
            &vec![MidiSrc::NoteOn {
                pitch: Pitch::new(Solfa::B, Octave::Oct4, SharpFlat::Sharp),
                velocity: note2.velocity(),
                channel: Default::default()
            }]
        );
        assert_eq!(
            events
                .events
                .get(&(1080 + note2.duration.tick_length()))
                .unwrap(),
            &vec![MidiSrc::NoteOff {
                pitch: Pitch::new(Solfa::B, Octave::Oct4, SharpFlat::Sharp),
                channel: Default::default()
            }]
        );
        assert_eq!(
            events.events.get(&(480 * 3 + 100)).unwrap(),
            &vec![MidiSrc::NoteOn {
                pitch: Pitch::new(Solfa::F, Octave::Oct4, SharpFlat::Sharp),
                velocity: note0.velocity(),
                channel: Default::default()
            }]
        );
        assert_eq!(
            events
                .events
                .get(&(480 * 3 + 100 + note0.duration.tick_length()))
                .unwrap(),
            &vec![MidiSrc::NoteOff {
                pitch: Pitch::new(Solfa::F, Octave::Oct4, SharpFlat::Sharp),
                channel: Default::default()
            }]
        );

        assert_eq!(events.tempo_table.len(), 7);
        let mut z = events.tempo_table.iter();
        assert_eq!(z.next(), Some(&(0, TempoValue::new(120))));
        assert_eq!(z.next(), Some(&(200, TempoValue::new(300))));
        assert_eq!(z.next(), Some(&(480, TempoValue::new(120))));
        assert_eq!(z.next(), Some(&(680, TempoValue::new(300))));
        assert_eq!(z.next(), Some(&(480 * 2, TempoValue::new(300))));
        assert_eq!(z.next(), Some(&(480 * 3, TempoValue::new(120))));
        assert_eq!(z.next(), Some(&(480 * 3 + 200, TempoValue::new(300))));
        assert_eq!(z.next(), None);

        let cycles_by_tick = events.cycles_by_accum_tick(48000, Duration::TICK_RESOLUTION as u32);
        let play_data = events.to_play_data(cycles_by_tick, 48000, 240);
        let midi_data = &play_data.midi_data;
        assert_eq!(midi_data.len(), 10);

        //      0    100  200  300 340 400   480 500  600      740   840 960
        //      |    |    |    |   |   |     :|  |    |        |     |   |D.C.
        //      |     <-- note0 -->               <-- note1 -->      |
        //      |                                      <-- note 2 -->
        // tempo|120      |300

        let cycle = 100 * 48000 * 60 / 120 / 240;
        assert_eq!(
            midi_data[0],
            (
                cycle,
                vec![vec![
                    0x90,
                    Pitch::new(Solfa::F, Octave::Oct4, SharpFlat::Sharp).value(),
                    Velocity::default().as_u8()
                ]]
            )
        );
        assert_eq!(play_data.cycle_to_tick(cycle, 48000), 100);

        let cycle = (200 * 48000 * 60 / 120 + 140 * 48000 * 60 / 300) / 240;
        assert_eq!(
            midi_data[1],
            (
                cycle,
                vec![vec![
                    0x90,
                    Pitch::new(Solfa::F, Octave::Oct4, SharpFlat::Sharp).value(),
                    0
                ]]
            )
        );
        assert_eq!(play_data.cycle_to_tick(cycle, 48000), 340);

        let cycle =
            (200 * 48000 * 60 / 120 + 280 * 48000 * 60 / 300 + 100 * 48000 * 60 / 120) / 240;
        assert_eq!(
            midi_data[2],
            (
                cycle,
                vec![vec![
                    0x90,
                    Pitch::new(Solfa::F, Octave::Oct4, SharpFlat::Sharp).value(),
                    Velocity::default().as_u8()
                ]]
            )
        );
        assert_eq!(play_data.cycle_to_tick(cycle, 48000), 580);
        assert_eq!(play_data.accum_tick_to_tick(580), 100);

        let cycle = (200 * 48000 * 60 / 120
            + 280 * 48000 * 60 / 300
            + 200 * 48000 * 60 / 120
            + 140 * 48000 * 60 / 300)
            / 240;
        assert_eq!(
            midi_data[3],
            (
                cycle,
                vec![vec![
                    0x90,
                    Pitch::new(Solfa::F, Octave::Oct4, SharpFlat::Sharp).value(),
                    0
                ]]
            )
        );
        assert_eq!(play_data.cycle_to_tick(cycle, 48000), 820);
        assert_eq!(play_data.accum_tick_to_tick(820), 340);

        let cycle = (200 * 48000 * 60 / 120
            + 280 * 48000 * 60 / 300
            + 200 * 48000 * 60 / 120
            + 300 * 48000 * 60 / 300)
            / 240;
        assert_eq!(
            midi_data[4],
            (
                cycle,
                vec![vec![0x90, note1.pitch.value(), Velocity::default().as_u8()]]
            )
        );
        assert_eq!(play_data.cycle_to_tick(cycle, 48000), 980);
        assert_eq!(play_data.accum_tick_to_tick(980), 500);

        let cycle = (200 * 48000 * 60 / 120
            + 280 * 48000 * 60 / 300
            + 200 * 48000 * 60 / 120
            + 400 * 48000 * 60 / 300)
            / 240;
        assert_eq!(
            midi_data[5],
            (
                cycle,
                vec![vec![
                    0x90,
                    Pitch::new(Solfa::B, Octave::Oct4, SharpFlat::Sharp).value(),
                    Velocity::default().as_u8()
                ]]
            )
        );
        assert_eq!(play_data.cycle_to_tick(cycle, 48000), 1080);
        assert_eq!(play_data.accum_tick_to_tick(1080), 600);

        let cycle = (200 * 48000 * 60 / 120
            + 280 * 48000 * 60 / 300
            + 200 * 48000 * 60 / 120
            + 540 * 48000 * 60 / 300)
            / 240;
        assert_eq!(
            midi_data[6],
            (cycle, vec![vec![0x90, note1.pitch.value(), 0]])
        );
        assert_eq!(play_data.cycle_to_tick(cycle, 48000), 1220);
        assert_eq!(play_data.accum_tick_to_tick(1220), 740);

        let cycle = (200 * 48000 * 60 / 120
            + 280 * 48000 * 60 / 300
            + 200 * 48000 * 60 / 120
            + 640 * 48000 * 60 / 300)
            / 240;
        assert_eq!(
            midi_data[7],
            (cycle, vec![vec![0x90, note1.pitch.value(), 0]])
        );
        assert_eq!(play_data.cycle_to_tick(cycle, 48000), 1320);
        assert_eq!(play_data.accum_tick_to_tick(1320), 840);

        let cycle = (200 * 48000 * 60 / 120
            + 280 * 48000 * 60 / 300
            + 200 * 48000 * 60 / 120
            + 760 * 48000 * 60 / 300
            + 100 * 48000 * 60 / 120)
            / 240;
        assert_eq!(
            midi_data[8],
            (
                cycle,
                vec![vec![
                    0x90,
                    Pitch::new(Solfa::F, Octave::Oct4, SharpFlat::Sharp).value(),
                    Velocity::default().as_u8()
                ]]
            )
        );
        assert_eq!(play_data.cycle_to_tick(cycle, 48000), 1540);
        assert_eq!(play_data.accum_tick_to_tick(1540), 100);

        let cycle = (200 * 48000 * 60 / 120
            + 280 * 48000 * 60 / 300
            + 200 * 48000 * 60 / 120
            + 760 * 48000 * 60 / 300
            + 200 * 48000 * 60 / 120
            + 140 * 48000 * 60 / 300)
            / 240;
        assert_eq!(
            midi_data[9],
            (
                cycle,
                vec![vec![
                    0x90,
                    Pitch::new(Solfa::F, Octave::Oct4, SharpFlat::Sharp).value(),
                    0
                ]]
            )
        );
        assert_eq!(play_data.cycle_to_tick(cycle, 48000), 1780);
        assert_eq!(play_data.accum_tick_to_tick(1780), 340);
    }

    #[test]
    fn with_ds() {
        let mut note_repo = BagStore::new(false);
        let note0 = Rc::new(Note {
            base_start_tick: 100,
            pitch: Pitch::new(Solfa::F, Octave::Oct4, SharpFlat::Null),
            ..Default::default()
        });
        note_repo.add(
            note0.start_tick(),
            note0.clone(),
            ModelChangeMetadata::default(),
        );
        let note1 = Rc::new(Note {
            base_start_tick: 500,
            pitch: Pitch::new(Solfa::G, Octave::Oct4, SharpFlat::Null),
            ..Default::default()
        });
        note_repo.add(
            note1.start_tick(),
            note1.clone(),
            ModelChangeMetadata::default(),
        );

        let mut bar_repo: Store<u32, Bar, ModelChangeMetadata> = Store::new(false);
        bar_repo.add(
            480,
            Bar::new(480, None, None, repeat_set!(Repeat::Segno)),
            ModelChangeMetadata::default(),
        );
        bar_repo.add(
            960,
            Bar::new(960, None, None, repeat_set!(Repeat::Ds)),
            ModelChangeMetadata::default(),
        );

        let tempo_repo = Store::new(false);

        let (events, _warnings) = create_midi_events(
            Rhythm::new(2, 4),
            Key::NONE,
            &note_repo,
            &bar_repo,
            &tempo_repo,
            &Store::new(false),
            &Store::new(false),
        )
        .unwrap();

        assert_eq!(events.events.len(), 6);
        assert_eq!(
            events.events.get(&100).unwrap(),
            &vec![MidiSrc::NoteOn {
                pitch: note0.pitch,
                velocity: note0.velocity(),
                channel: Default::default()
            }]
        );
        assert_eq!(
            events.events.get(&340).unwrap(),
            &vec![MidiSrc::NoteOff {
                pitch: note0.pitch,
                channel: Default::default()
            }]
        );

        assert_eq!(
            events.events.get(&500).unwrap(),
            &vec![MidiSrc::NoteOn {
                pitch: note1.pitch,
                velocity: note1.velocity(),
                channel: Default::default()
            }]
        );
        assert_eq!(
            events.events.get(&740).unwrap(),
            &vec![MidiSrc::NoteOff {
                pitch: note1.pitch,
                channel: Default::default()
            }]
        );

        assert_eq!(
            events.events.get(&980).unwrap(),
            &vec![MidiSrc::NoteOn {
                pitch: note1.pitch,
                velocity: note1.velocity(),
                channel: Default::default()
            }]
        );
        assert_eq!(
            events.events.get(&1220).unwrap(),
            &vec![MidiSrc::NoteOff {
                pitch: note1.pitch,
                channel: Default::default()
            }]
        );

        let cycles_by_tick = events.cycles_by_accum_tick(48000, Duration::TICK_RESOLUTION as u32);
        let play_data = events.to_play_data(cycles_by_tick, 48000, 240);
        let midi_data = &play_data.midi_data;

        //      0    100  200  300 340 400 480    500  600  700 740   900 960
        //      |    |    |    |   |   |   |Segno |    |    |   |     |   |D.S.
        //            <-- note0 -->                <-- note1 -->
        // tempo|120

        let cycle = 100 * 48000 * 60 / 120 / 240;
        assert_eq!(
            midi_data[0],
            (
                cycle,
                vec![vec![0x90, note0.pitch.value(), Velocity::default().as_u8()]]
            )
        );
        assert_eq!(play_data.cycle_to_tick(cycle, 48000), 100);
        assert_eq!(play_data.accum_tick_to_tick(100), 100);

        let cycle = 340 * 48000 * 60 / 120 / 240;
        assert_eq!(
            midi_data[1],
            (cycle, vec![vec![0x90, note0.pitch.value(), 0]])
        );
        assert_eq!(play_data.cycle_to_tick(cycle, 48000), 340);
        assert_eq!(play_data.accum_tick_to_tick(340), 340);

        let cycle = 500 * 48000 * 60 / 120 / 240;
        assert_eq!(
            midi_data[2],
            (
                cycle,
                vec![vec![0x90, note1.pitch.value(), Velocity::default().as_u8()]]
            )
        );
        assert_eq!(play_data.cycle_to_tick(cycle, 48000), 500);
        assert_eq!(play_data.accum_tick_to_tick(500), 500);

        let cycle = 740 * 48000 * 60 / 120 / 240;
        assert_eq!(
            midi_data[3],
            (cycle, vec![vec![0x90, note1.pitch.value(), 0]])
        );
        assert_eq!(play_data.cycle_to_tick(cycle, 48000), 740);
        assert_eq!(play_data.accum_tick_to_tick(740), 740);

        let cycle = 980 * 48000 * 60 / 120 / 240;
        assert_eq!(
            midi_data[4],
            (
                cycle,
                vec![vec![0x90, note1.pitch.value(), Velocity::default().as_u8()]]
            )
        );
        assert_eq!(play_data.cycle_to_tick(cycle, 48000), 980);
        assert_eq!(play_data.accum_tick_to_tick(980), 500);

        let cycle = 1220 * 48000 * 60 / 120 / 240;
        assert_eq!(
            midi_data[5],
            (cycle, vec![vec![0x90, note1.pitch.value(), 0]])
        );
        assert_eq!(play_data.cycle_to_tick(cycle, 48000), 1220);
        assert_eq!(play_data.accum_tick_to_tick(1220), 740);
    }

    #[test]
    fn specify_start_tick() {
        let mut note_repo = BagStore::new(false);
        let note0 = Rc::new(Note {
            base_start_tick: 100,
            pitch: Pitch::new(Solfa::F, Octave::Oct4, SharpFlat::Null),
            ..Default::default()
        });
        note_repo.add(
            note0.start_tick(),
            note0.clone(),
            ModelChangeMetadata::default(),
        );
        let note1 = Rc::new(Note {
            base_start_tick: 500,
            pitch: Pitch::new(Solfa::G, Octave::Oct4, SharpFlat::Null),
            ..Default::default()
        });
        note_repo.add(
            note1.start_tick(),
            note1.clone(),
            ModelChangeMetadata::default(),
        );

        let mut bar_repo: Store<u32, Bar, ModelChangeMetadata> = Store::new(false);
        bar_repo.add(
            480,
            Bar::new(480, None, None, repeat_set!(Repeat::Segno)),
            ModelChangeMetadata::default(),
        );
        bar_repo.add(
            960,
            Bar::new(960, None, None, repeat_set!(Repeat::Ds)),
            ModelChangeMetadata::default(),
        );

        let tempo_repo = Store::new(false);

        //      0    100  200  300 340 400 480    500  600  700 740   900 960
        //      |    |    |    |   |   |   |Segno |    |    |   |     |   |D.S.
        //            <-- note0 -->                <-- note1 -->
        // tempo|120

        let (events, _warnings) = create_midi_events(
            Rhythm::new(2, 4),
            Key::NONE,
            &note_repo,
            &bar_repo,
            &tempo_repo,
            &Store::new(false),
            &Store::new(false),
        )
        .unwrap();

        assert_eq!(events.events.len(), 6);
        assert_eq!(
            events.events.get(&100).unwrap(),
            &vec![MidiSrc::NoteOn {
                pitch: note0.pitch,
                velocity: note0.velocity(),
                channel: Default::default()
            }]
        );
        assert_eq!(
            events.events.get(&340).unwrap(),
            &vec![MidiSrc::NoteOff {
                pitch: note0.pitch,
                channel: Default::default()
            }]
        );

        assert_eq!(
            events.events.get(&500).unwrap(),
            &vec![MidiSrc::NoteOn {
                pitch: note1.pitch,
                velocity: note1.velocity(),
                channel: Default::default()
            }]
        );
        assert_eq!(
            events.events.get(&740).unwrap(),
            &vec![MidiSrc::NoteOff {
                pitch: note1.pitch,
                channel: Default::default()
            }]
        );

        assert_eq!(
            events.events.get(&980).unwrap(),
            &vec![MidiSrc::NoteOn {
                pitch: note1.pitch,
                velocity: note1.velocity(),
                channel: Default::default()
            }]
        );
        assert_eq!(
            events.events.get(&1220).unwrap(),
            &vec![MidiSrc::NoteOff {
                pitch: note1.pitch,
                channel: Default::default()
            }]
        );
    }

    #[test]
    fn key_changes() {
        let mut note_repo = BagStore::new(false);
        let note0 = Rc::new(Note {
            base_start_tick: 480,
            pitch: Pitch::new(Solfa::F, Octave::Oct4, SharpFlat::Null),
            ..Default::default()
        });
        note_repo.add(
            note0.start_tick(),
            note0.clone(),
            ModelChangeMetadata::default(),
        );

        let mut bar_repo: Store<u32, Bar, ModelChangeMetadata> = Store::new(false);
        bar_repo.add(
            240,
            Bar::new(240, None, Some(Key::NONE), repeat_set!()),
            ModelChangeMetadata::default(),
        );
        bar_repo.add(
            480,
            Bar::new(480, None, None, repeat_set!()),
            ModelChangeMetadata::default(),
        );

        let (events, _warnings) = create_midi_events(
            Rhythm::new(4, 4),
            Key::SHARP_1,
            &note_repo,
            &bar_repo,
            &Store::new(false),
            &Store::new(false),
            &Store::new(false),
        ).unwrap();

        assert_eq!(events.events.len(), 2);
        assert_eq!(
            events.events.get(&480).unwrap(),
            &vec![MidiSrc::NoteOn {
                pitch: note0.pitch,
                velocity: note0.velocity(),
                channel: Default::default()
            }]
        );
    }
}
