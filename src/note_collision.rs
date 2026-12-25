use crate::note::Note;
use crate::can_apply::CanApply;

/// 音符同士の衝突を表す構造体
///
/// 2つの音符が同じ音程、同じチャネルで、時間的に重なっている場合に衝突とみなします。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoteCollision {
    /// 衝突している最初の音符
    pub note0: Note,
    /// 衝突している2番目の音符
    pub note1: Note,
}

/// 2つの音符が衝突しているかどうかを判定します。
///
/// 次の条件をすべて満たす場合に衝突していると判定します：
/// - 実際の音程が同じである（臨時記号と調号を適用した後の[`pitch.value()`](crate::pitch::Pitch::value)が同一）
/// - チャネルが同じである（[`note.channel`](crate::note::Note::channel)）
/// - Note0の[`start_tick()`](crate::note::Note::start_tick) <= Note1の[`start_tick()`](crate::note::Note::start_tick)
/// - Note1の[`start_tick()`](crate::note::Note::start_tick) < Note0の[`start_tick()`](crate::note::Note::start_tick) + [`duration.tick_length()`](crate::duration::Duration::tick_length)
///
/// # 引数
///
/// * `note0` - 最初の音符
/// * `note1` - 2番目の音符
/// * `pitch0` - note0の実際の音高（臨時記号と調号を適用済み）。`None`の場合は`note0.pitch`を使用
/// * `pitch1` - note1の実際の音高（臨時記号と調号を適用済み）。`None`の場合は`note1.pitch`を使用
///
/// # 戻り値
///
/// 衝突している場合は`true`、そうでない場合は`false`
///
/// # 例
///
/// ```
/// use klavier_core::note::Note;
/// use klavier_core::note_collision::is_collision;
/// use klavier_core::pitch::Pitch;
/// use klavier_core::solfa::Solfa;
/// use klavier_core::octave::Octave;
/// use klavier_core::sharp_flat::SharpFlat;
/// use klavier_core::duration::{Duration, Numerator, Denominator, Dots};
/// use klavier_core::velocity::Velocity;
/// use klavier_core::channel::Channel;
///
/// let note0 = Note {
///     base_start_tick: 0,
///     pitch: Pitch::new(Solfa::C, Octave::Oct4, SharpFlat::Null),
///     duration: Duration::new(Numerator::Quarter, Denominator::from_value(2).unwrap(), Dots::ZERO),
///     channel: Channel::new(0),
///     base_velocity: Velocity::new(100),
///     ..Default::default()
/// };
///
/// let note1 = Note {
///     base_start_tick: 100,
///     pitch: Pitch::new(Solfa::C, Octave::Oct4, SharpFlat::Null),
///     duration: Duration::new(Numerator::Quarter, Denominator::from_value(2).unwrap(), Dots::ZERO),
///     channel: Channel::new(0),
///     base_velocity: Velocity::new(100),
///     ..Default::default()
/// };
///
/// assert!(is_collision(&note0, &note1, None, None));
/// ```
pub fn is_collision(note0: &Note, note1: &Note, pitch0: Option<crate::pitch::Pitch>, pitch1: Option<crate::pitch::Pitch>) -> bool {
    // 実際の音程を取得（Noneの場合は元のpitchを使用）
    let actual_pitch0 = pitch0.unwrap_or(note0.pitch);
    let actual_pitch1 = pitch1.unwrap_or(note1.pitch);
    
    // 実際の音程が異なる場合は衝突しない（臨時記号と調号を適用済み）
    if actual_pitch0.value() != actual_pitch1.value() {
        return false;
    }

    // チャネルが異なる場合は衝突しない
    if note0.channel != note1.channel {
        return false;
    }

    let note0_start = note0.start_tick();
    let note1_start = note1.start_tick();

    // Note0のstart_tick() <= Note1のstart_tick()を確認
    if note0_start > note1_start {
        return false;
    }

    // Note1のstart_tick() < Note0のstart_tick() + duration.tick_length()を確認
    let note0_end = note0_start + note0.duration.tick_length();
    note1_start < note0_end
}

/// 音符のリストから最初に見つかった衝突を返します。
///
/// # 引数
///
/// * `notes` - 検査する音符のスライス（start_tickで昇順ソート済みであること）
///
/// # 戻り値
///
/// 最初に見つかった衝突、または衝突がない場合は`None`
///
/// # 前提条件
///
/// この関数は、音符がstart_tickで昇順ソート済みであることを**必須**とします。
/// ソートされていない場合、一部の衝突を検出できない可能性があります。
///
/// # 例
///
/// ```
/// use klavier_core::note::Note;
/// use klavier_core::note_collision::find_first_collision;
/// use klavier_core::pitch::Pitch;
/// use klavier_core::solfa::Solfa;
/// use klavier_core::octave::Octave;
/// use klavier_core::sharp_flat::SharpFlat;
/// use klavier_core::duration::{Duration, Numerator, Denominator, Dots};
/// use klavier_core::velocity::Velocity;
/// use klavier_core::channel::Channel;
///
/// let note0 = Note {
///     base_start_tick: 0,
///     pitch: Pitch::new(Solfa::C, Octave::Oct4, SharpFlat::Null),
///     duration: Duration::new(Numerator::Quarter, Denominator::from_value(2).unwrap(), Dots::ZERO),
///     channel: Channel::new(0),
///     base_velocity: Velocity::new(100),
///     ..Default::default()
/// };
/// let note1 = Note {
///     base_start_tick: 100,
///     pitch: Pitch::new(Solfa::C, Octave::Oct4, SharpFlat::Null),
///     duration: Duration::new(Numerator::Quarter, Denominator::from_value(2).unwrap(), Dots::ZERO),
///     channel: Channel::new(0),
///     base_velocity: Velocity::new(100),
///     ..Default::default()
/// };
/// let notes = vec![note0.clone(), note1.clone()];
///
/// let collision = find_first_collision(&notes);
/// assert!(collision.is_some());
/// let c = collision.unwrap();
/// assert_eq!(c.note0, note0);
/// assert_eq!(c.note1, note1);
/// ```
pub fn find_first_collision(notes: &[Note]) -> Option<NoteCollision> {
    for i in 0..notes.len() {
        let note0 = &notes[i];
        let note0_end = note0.start_tick() + note0.tick_len();
        
        for j in (i + 1)..notes.len() {
            let note1 = &notes[j];
            
            // note1のstart_tickがnote0の終了時刻以降なら、これ以降の音符とは衝突しない
            // （音符がstart_tickでソートされているため）
            if note1.start_tick() >= note0_end {
                break;
            }
            
            if is_collision(note0, note1, None, None) {
                return Some(NoteCollision {
                    note0: note0.clone(),
                    note1: note1.clone(),
                });
            }
        }
    }

    None
}

/// 音符のリストから衝突しているペアをすべて検出します。
///
/// # 引数
///
/// * `notes` - 検査する音符のスライス（start_tickで昇順ソート済みであること）
///
/// # 戻り値
///
/// 衝突している音符のペアのベクター。各ペアは[`NoteCollision`]構造体で表されます。
///
/// # 前提条件
///
/// この関数は、音符がstart_tickで昇順ソート済みであることを**必須**とします。
/// ソートされていない場合、一部の衝突を検出できない可能性があります。
///
/// # 例
///
/// ```
/// use klavier_core::note::Note;
/// use klavier_core::note_collision::find_all_collisions;
/// use klavier_core::pitch::Pitch;
/// use klavier_core::solfa::Solfa;
/// use klavier_core::octave::Octave;
/// use klavier_core::sharp_flat::SharpFlat;
/// use klavier_core::duration::{Duration, Numerator, Denominator, Dots};
/// use klavier_core::velocity::Velocity;
/// use klavier_core::channel::Channel;
///
/// let note0 = Note {
///     base_start_tick: 0,
///     pitch: Pitch::new(Solfa::C, Octave::Oct4, SharpFlat::Null),
///     duration: Duration::new(Numerator::Quarter, Denominator::from_value(2).unwrap(), Dots::ZERO),
///     channel: Channel::new(0),
///     base_velocity: Velocity::new(100),
///     ..Default::default()
/// };
/// let note1 = Note {
///     base_start_tick: 100,
///     pitch: Pitch::new(Solfa::C, Octave::Oct4, SharpFlat::Null),
///     duration: Duration::new(Numerator::Quarter, Denominator::from_value(2).unwrap(), Dots::ZERO),
///     channel: Channel::new(0),
///     base_velocity: Velocity::new(100),
///     ..Default::default()
/// };
/// let notes = vec![note0.clone(), note1.clone()];
///
/// let collisions = find_all_collisions(&notes);
/// assert_eq!(collisions.len(), 1);
/// assert_eq!(collisions[0].note0, note0);
/// assert_eq!(collisions[0].note1, note1);
/// ```
pub fn find_all_collisions(notes: &[Note]) -> Vec<NoteCollision> {
    let mut collisions = Vec::new();

    for i in 0..notes.len() {
        let note0 = &notes[i];
        let note0_end = note0.start_tick() + note0.duration.tick_length();
        
        for j in (i + 1)..notes.len() {
            let note1 = &notes[j];
            
            // note1のstart_tickがnote0の終了時刻以降なら、これ以降の音符とは衝突しない
            // （音符がstart_tickでソートされているため）
            if note1.start_tick() >= note0_end {
                break;
            }
            
            if is_collision(note0, note1, None, None) {
                collisions.push(NoteCollision {
                    note0: note0.clone(),
                    note1: note1.clone(),
                });
            }
        }
    }

    collisions
}

/// Resolves a collision between two notes by adjusting the end_tick of the earlier note.
///
/// This function performs the following checks:
/// 1. Verifies that exactly 2 notes are provided
/// 2. Confirms that the notes are in collision state
/// 3. Ensures the notes don't have the same start_tick
///
/// If all checks pass, it adjusts the end_tick of the note with the smaller start_tick
/// to match the start_tick of the other note.
///
/// # Arguments
///
/// * `notes` - A slice containing exactly 2 notes to resolve collision for
///
/// # Returns
///
/// * `Ok(Note)` - The modified note with adjusted duration
/// * `Err(&'static str)` - Error message if validation fails
///
/// # Errors
///
/// Returns an error if:
/// - The number of notes is not exactly 2
/// - The notes are not in collision state
/// - Both notes have the same start_tick
///
/// # Example
///
/// ```
/// use klavier_core::note::Note;
/// use klavier_core::note_collision::resolve_note_collision;
/// use klavier_core::pitch::Pitch;
/// use klavier_core::solfa::Solfa;
/// use klavier_core::octave::Octave;
/// use klavier_core::sharp_flat::SharpFlat;
/// use klavier_core::duration::{Duration, Numerator, Denominator, Dots};
/// use klavier_core::velocity::Velocity;
/// use klavier_core::channel::Channel;
///
/// let note0 = Note {
///     base_start_tick: 0,
///     pitch: Pitch::new(Solfa::C, Octave::Oct4, SharpFlat::Null),
///     duration: Duration::new(Numerator::Quarter, Denominator::from_value(2).unwrap(), Dots::ZERO),
///     channel: Channel::new(0),
///     base_velocity: Velocity::new(100),
///     ..Default::default()
/// };
///
/// let note1 = Note {
///     base_start_tick: 100,
///     pitch: Pitch::new(Solfa::C, Octave::Oct4, SharpFlat::Null),
///     duration: Duration::new(Numerator::Quarter, Denominator::from_value(2).unwrap(), Dots::ZERO),
///     channel: Channel::new(0),
///     base_velocity: Velocity::new(100),
///     ..Default::default()
/// };
///
/// let notes = vec![note0, note1];
/// let result = resolve_note_collision(&notes);
/// assert!(result.is_ok());
/// ```
pub fn resolve_note_collision(notes: &[Note]) -> Result<Note, &'static str> {
    // Check if exactly 2 notes are selected
    if notes.len() != 2 {
        return Err("Exactly 2 notes must be selected");
    }

    let note0 = &notes[0];
    let note1 = &notes[1];

    // Check if the notes are in collision state
    let in_collision = is_collision(note0, note1, None, None) || is_collision(note1, note0, None, None);
    if !in_collision {
        return Err("The selected notes are not in collision");
    }

    // Check if both notes have the same start_tick
    if note0.start_tick() == note1.start_tick() {
        return Err("Cannot resolve collision: both notes have the same start_tick");
    }

    // Determine which note starts earlier
    let (earlier_note, later_note) = if note0.start_tick() < note1.start_tick() {
        (note0, note1)
    } else {
        (note1, note0)
    };

    // Calculate the new tick length for the earlier note
    // The end_tick should match the start_tick of the later note
    let new_tick_length = later_note.start_tick() - earlier_note.start_tick();
    
    // Create a new note with adjusted duration using duration_trimmer
    let mut resolved_note = earlier_note.clone();
    
    // Get the base tick length
    let base_tick_length = resolved_note.duration.tick_length() as i64;
    
    // Get the existing trimmer values as PercentU16
    let rate0 = resolved_note.duration_trimmer.value(0);
    let rate1 = resolved_note.duration_trimmer.value(1);
    let rate2 = resolved_note.duration_trimmer.value(2);
    
    // PercentU16 internally stores values as value * 1000 (e.g., 1.0 = 1000, 0.5 = 500)
    // PercentU16::apply does: (input * internal_value) / 1000
    //
    // After applying rate0, rate1, rate2:
    // result = ((base * rate0_internal / 1000) * rate1_internal / 1000) * rate2_internal / 1000
    //        = base * rate0_internal * rate1_internal * rate2_internal / (1000^3)
    //
    // We need: base * rate0_internal * rate1_internal * rate2_internal * rate3_internal / (1000^4) = new_tick_length
    // So: rate3_internal = (new_tick_length * 1000^4) / (base * rate0_internal * rate1_internal * rate2_internal)
    //                    = (new_tick_length * 1000) / (base * rate0_internal * rate1_internal * rate2_internal / 1000^3)
    
    // Calculate the intermediate result after applying rate0, rate1, rate2
    // Apply each rate in sequence: base -> rate2 -> rate1 -> rate0
    let after_rate2 = rate2.apply(base_tick_length as u32);
    let after_rate1 = rate1.apply(after_rate2);
    let intermediate = rate0.apply(after_rate1) as i64;
    
    // Calculate rate3_internal value needed
    // We need: intermediate * rate3_internal / 1000 = new_tick_length
    // So: rate3_internal = (new_tick_length * 1000) / intermediate
    let rate3_internal = if intermediate > 0 {
        ((new_tick_length as i64) * 1000) / intermediate
    } else {
        // Fallback: calculate directly from base
        ((new_tick_length as i64) * 1000) / base_tick_length
    };
    
    // Clamp to valid PercentU16 range (0-2000, representing 0.0-2.0)
    let rate3_internal = rate3_internal.max(0).min(2000) as u16;
    let rate3 = crate::percent::PercentU16::from_value(rate3_internal);
    
    // Create new RateTrimmer with the adjusted 4th value
    resolved_note.duration_trimmer = crate::trimmer::RateTrimmer::from_array([rate0, rate1, rate2, rate3]);

    Ok(resolved_note)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::channel::Channel;
    use crate::duration::{Denominator, Dots, Duration, Numerator};
    use crate::note::Note;
    use crate::octave::Octave;
    use crate::pitch::Pitch;
    use crate::sharp_flat::SharpFlat;
    use crate::solfa::Solfa;
    use crate::velocity::Velocity;

    fn create_test_note(
        start_tick: u32,
        pitch_value: (Solfa, Octave),
        duration: Duration,
        channel: u8,
    ) -> Note {
        Note {
            base_start_tick: start_tick,
            pitch: Pitch::new(pitch_value.0, pitch_value.1, SharpFlat::Null),
            duration,
            channel: Channel::new(channel),
            base_velocity: Velocity::new(100),
            ..Default::default()
        }
    }

    #[test]
    fn test_collision_same_pitch_overlapping() {
        // 同じ音程、同じチャネル、時間的に重なっている
        let note0 = create_test_note(
            0,
            (Solfa::C, Octave::Oct4),
            Duration::new(Numerator::Quarter, Denominator::from_value(2).unwrap(), Dots::ZERO),
            0,
        );
        let note1 = create_test_note(
            100,
            (Solfa::C, Octave::Oct4),
            Duration::new(Numerator::Quarter, Denominator::from_value(2).unwrap(), Dots::ZERO),
            0,
        );

        assert!(is_collision(&note0, &note1, None, None));
    }

    #[test]
    fn test_no_collision_different_pitch() {
        // 異なる音程
        let note0 = create_test_note(
            0,
            (Solfa::C, Octave::Oct4),
            Duration::new(Numerator::Quarter, Denominator::from_value(2).unwrap(), Dots::ZERO),
            0,
        );
        let note1 = create_test_note(
            100,
            (Solfa::D, Octave::Oct4),
            Duration::new(Numerator::Quarter, Denominator::from_value(2).unwrap(), Dots::ZERO),
            0,
        );

        assert!(!is_collision(&note0, &note1, None, None));
    }

    #[test]
    fn test_no_collision_different_channel() {
        // 異なるチャネル
        let note0 = create_test_note(
            0,
            (Solfa::C, Octave::Oct4),
            Duration::new(Numerator::Quarter, Denominator::from_value(2).unwrap(), Dots::ZERO),
            0,
        );
        let note1 = create_test_note(
            100,
            (Solfa::C, Octave::Oct4),
            Duration::new(Numerator::Quarter, Denominator::from_value(2).unwrap(), Dots::ZERO),
            1,
        );

        assert!(!is_collision(&note0, &note1, None, None));
    }

    #[test]
    fn test_no_collision_no_overlap() {
        // 時間的に重なっていない（note0が終わった後にnote1が始まる）
        let note0 = create_test_note(
            0,
            (Solfa::C, Octave::Oct4),
            Duration::new(Numerator::Quarter, Denominator::from_value(2).unwrap(), Dots::ZERO),
            0,
        );
        let note1 = create_test_note(
            240, // note0の終了時刻（0 + 240）と同じ
            (Solfa::C, Octave::Oct4),
            Duration::new(Numerator::Quarter, Denominator::from_value(2).unwrap(), Dots::ZERO),
            0,
        );

        assert!(!is_collision(&note0, &note1, None, None));
    }

    #[test]
    fn test_collision_exact_boundary() {
        // 境界値テスト：note1がnote0の終了時刻の1tick前に始まる
        let note0 = create_test_note(
            0,
            (Solfa::C, Octave::Oct4),
            Duration::new(Numerator::Quarter, Denominator::from_value(2).unwrap(), Dots::ZERO),
            0,
        );
        let note1 = create_test_note(
            239, // note0の終了時刻（240）の1tick前
            (Solfa::C, Octave::Oct4),
            Duration::new(Numerator::Quarter, Denominator::from_value(2).unwrap(), Dots::ZERO),
            0,
        );

        assert!(is_collision(&note0, &note1, None, None));
    }

    #[test]
    fn test_collision_same_start_time() {
        // 同時に始まる音符
        let note0 = create_test_note(
            100,
            (Solfa::C, Octave::Oct4),
            Duration::new(Numerator::Quarter, Denominator::from_value(2).unwrap(), Dots::ZERO),
            0,
        );
        let note1 = create_test_note(
            100,
            (Solfa::C, Octave::Oct4),
            Duration::new(Numerator::Quarter, Denominator::from_value(2).unwrap(), Dots::ZERO),
            0,
        );

        assert!(is_collision(&note0, &note1, None, None));
    }

    #[test]
    fn test_find_all_collisions_multiple() {
        let notes = vec![
            create_test_note(
                0,
                (Solfa::C, Octave::Oct4),
                Duration::new(Numerator::Quarter, Denominator::from_value(2).unwrap(), Dots::ZERO),
                0,
            ),
            create_test_note(
                100,
                (Solfa::C, Octave::Oct4),
                Duration::new(Numerator::Quarter, Denominator::from_value(2).unwrap(), Dots::ZERO),
                0,
            ),
            create_test_note(
                200,
                (Solfa::C, Octave::Oct4),
                Duration::new(Numerator::Quarter, Denominator::from_value(2).unwrap(), Dots::ZERO),
                0,
            ),
        ];

        let collisions = find_all_collisions(&notes);
        assert_eq!(collisions.len(), 3);
        assert_eq!(collisions[0].note0, notes[0]);
        assert_eq!(collisions[0].note1, notes[1]);
        assert_eq!(collisions[1].note0, notes[0]);
        assert_eq!(collisions[1].note1, notes[2]);
        assert_eq!(collisions[2].note0, notes[1]);
        assert_eq!(collisions[2].note1, notes[2]);
    }

    #[test]
    fn test_find_all_collisions_no_collision() {
        let notes = vec![
            create_test_note(
                0,
                (Solfa::C, Octave::Oct4),
                Duration::new(Numerator::Quarter, Denominator::from_value(2).unwrap(), Dots::ZERO),
                0,
            ),
            create_test_note(
                240,
                (Solfa::C, Octave::Oct4),
                Duration::new(Numerator::Quarter, Denominator::from_value(2).unwrap(), Dots::ZERO),
                0,
            ),
        ];

        let collisions = find_all_collisions(&notes);
        assert_eq!(collisions.len(), 0);
    }

    #[test]
    fn test_find_all_collisions_different_channels() {
        let notes = vec![
            create_test_note(
                0,
                (Solfa::C, Octave::Oct4),
                Duration::new(Numerator::Quarter, Denominator::from_value(2).unwrap(), Dots::ZERO),
                0,
            ),
            create_test_note(
                100,
                (Solfa::C, Octave::Oct4),
                Duration::new(Numerator::Quarter, Denominator::from_value(2).unwrap(), Dots::ZERO),
                1,
            ),
        ];

        let collisions = find_all_collisions(&notes);
        assert_eq!(collisions.len(), 0);
    }

    #[test]
    fn test_find_first_collision_found() {
        let notes = vec![
            create_test_note(
                0,
                (Solfa::C, Octave::Oct4),
                Duration::new(Numerator::Quarter, Denominator::from_value(2).unwrap(), Dots::ZERO),
                0,
            ),
            create_test_note(
                100,
                (Solfa::C, Octave::Oct4),
                Duration::new(Numerator::Quarter, Denominator::from_value(2).unwrap(), Dots::ZERO),
                0,
            ),
            create_test_note(
                200,
                (Solfa::C, Octave::Oct4),
                Duration::new(Numerator::Quarter, Denominator::from_value(2).unwrap(), Dots::ZERO),
                0,
            ),
        ];

        let collision = find_first_collision(&notes);
        assert!(collision.is_some());
        let collision = collision.unwrap();
        assert_eq!(collision.note0, notes[0]);
        assert_eq!(collision.note1, notes[1]);
    }

    #[test]
    fn test_find_first_collision_not_found() {
        let notes = vec![
            create_test_note(
                0,
                (Solfa::C, Octave::Oct4),
                Duration::new(Numerator::Quarter, Denominator::from_value(2).unwrap(), Dots::ZERO),
                0,
            ),
            create_test_note(
                240,
                (Solfa::C, Octave::Oct4),
                Duration::new(Numerator::Quarter, Denominator::from_value(2).unwrap(), Dots::ZERO),
                0,
            ),
        ];

        let collision = find_first_collision(&notes);
        assert!(collision.is_none());
    }

    #[test]
    fn test_collision_reversed_order() {
        // note1のstart_tickがnote0より小さい場合
        let note0 = create_test_note(
            200,
            (Solfa::C, Octave::Oct4),
            Duration::new(Numerator::Quarter, Denominator::from_value(2).unwrap(), Dots::ZERO),
            0,
        );
        let note1 = create_test_note(
            100,
            (Solfa::C, Octave::Oct4),
            Duration::new(Numerator::Quarter, Denominator::from_value(2).unwrap(), Dots::ZERO),
            0,
        );

        // is_collision関数は順序を考慮するので、この場合はfalse
        assert!(!is_collision(&note0, &note1, None, None));
        // 逆順ならtrue
        assert!(is_collision(&note1, &note0, None, None));
    }

    #[test]
    fn test_resolve_note_collision_success() {
        // 衝突している2つの音符を作成
        let note0 = create_test_note(
            0,
            (Solfa::C, Octave::Oct4),
            Duration::new(Numerator::Quarter, Denominator::from_value(2).unwrap(), Dots::ZERO),
            0,
        );
        let note1 = create_test_note(
            100,
            (Solfa::C, Octave::Oct4),
            Duration::new(Numerator::Quarter, Denominator::from_value(2).unwrap(), Dots::ZERO),
            0,
        );

        let notes = vec![note0.clone(), note1.clone()];
        let result = resolve_note_collision(&notes);
        
        assert!(result.is_ok());
        let resolved = result.unwrap();
        
        // 解決された音符のstart_tickは変わらない
        assert_eq!(resolved.start_tick(), note0.start_tick());
        // 解決された音符のend_tickはnote1のstart_tickより前または同じ位置にある
        let end_tick = resolved.start_tick() + resolved.tick_len();
        let target_tick = note1.start_tick();
        assert!(end_tick <= target_tick, "end_tick {} should be <= target_tick {}", end_tick, target_tick);
        // 整数除算の丸め誤差で最大1tickの差を許容
        assert!(target_tick - end_tick <= 1, "difference {} should be <= 1", target_tick - end_tick);
    }

    #[test]
    fn test_resolve_note_collision_wrong_count() {
        // 1つの音符のみ
        let note0 = create_test_note(
            0,
            (Solfa::C, Octave::Oct4),
            Duration::new(Numerator::Quarter, Denominator::from_value(2).unwrap(), Dots::ZERO),
            0,
        );
        
        let notes = vec![note0];
        let result = resolve_note_collision(&notes);
        
        assert!(result.is_err());
        assert_eq!(result.unwrap_err(), "Exactly 2 notes must be selected");
    }

    #[test]
    fn test_resolve_note_collision_not_colliding() {
        // 衝突していない2つの音符
        let note0 = create_test_note(
            0,
            (Solfa::C, Octave::Oct4),
            Duration::new(Numerator::Quarter, Denominator::from_value(2).unwrap(), Dots::ZERO),
            0,
        );
        let note1 = create_test_note(
            240, // note0の終了時刻と同じ
            (Solfa::C, Octave::Oct4),
            Duration::new(Numerator::Quarter, Denominator::from_value(2).unwrap(), Dots::ZERO),
            0,
        );

        let notes = vec![note0, note1];
        let result = resolve_note_collision(&notes);
        
        assert!(result.is_err());
        assert_eq!(result.unwrap_err(), "The selected notes are not in collision");
    }

    #[test]
    fn test_resolve_note_collision_same_start_tick() {
        // 同じstart_tickを持つ2つの音符
        let note0 = create_test_note(
            100,
            (Solfa::C, Octave::Oct4),
            Duration::new(Numerator::Quarter, Denominator::from_value(2).unwrap(), Dots::ZERO),
            0,
        );
        let note1 = create_test_note(
            100,
            (Solfa::C, Octave::Oct4),
            Duration::new(Numerator::Quarter, Denominator::from_value(2).unwrap(), Dots::ZERO),
            0,
        );

        let notes = vec![note0, note1];
        let result = resolve_note_collision(&notes);
        
        assert!(result.is_err());
        assert_eq!(result.unwrap_err(), "Cannot resolve collision: both notes have the same start_tick");
    }

    #[test]
    fn test_resolve_note_collision_reverse_order() {
        // 逆順で渡された場合でも正しく動作する
        let note0 = create_test_note(
            0,
            (Solfa::C, Octave::Oct4),
            Duration::new(Numerator::Quarter, Denominator::from_value(2).unwrap(), Dots::ZERO),
            0,
        );
        let note1 = create_test_note(
            100,
            (Solfa::C, Octave::Oct4),
            Duration::new(Numerator::Quarter, Denominator::from_value(2).unwrap(), Dots::ZERO),
            0,
        );

        // 逆順で渡す
        let notes = vec![note1.clone(), note0.clone()];
        let result = resolve_note_collision(&notes);
        
        assert!(result.is_ok());
        let resolved = result.unwrap();
        
        // 解決された音符はnote0（より早い方）
        assert_eq!(resolved.start_tick(), note0.start_tick());
        // 解決された音符のend_tickはnote1のstart_tickより前または同じ位置にある
        let end_tick = resolved.start_tick() + resolved.tick_len();
        let target_tick = note1.start_tick();
        assert!(end_tick <= target_tick, "end_tick {} should be <= target_tick {}", end_tick, target_tick);
        // 整数除算の丸め誤差で最大1tickの差を許容
        assert!(target_tick - end_tick <= 1, "difference {} should be <= 1", target_tick - end_tick);
    }
}

// Made with Bob
