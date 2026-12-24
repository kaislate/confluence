//! Crash-safe persistence of mutating commands.
//!
//! The journal is a file of framed `Envelope<Command>`s. On open it is replayed;
//! a torn final frame (crash mid-write) is cut off. A complete record written by
//! a newer engine that this build cannot decode (a command added after it) is
//! skipped and kept on disk, so rolling back does not lose what follows it.
//! `compact` rewrites it atomically (temp file + rename) as the minimal commands
//! for the current state. A journal has exactly one writer: `open` takes an
//! exclusive lock file first and holds it until the `Journal` is dropped.

use std::fs::{self, File, OpenOptions};
use std::io::{self, BufReader, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use confluence_api::{read_frame, write_frame, Command, Envelope, FrameError, API_VERSION};

/// The journal's own record format version. It changes only when a journaled
/// command's encoding changes, not with every Control API bump, so an older
/// engine can still read the journal after an upgrade is rolled back.
pub const JOURNAL_VERSION: u16 = 1;

fn record(id: u32, cmd: &Command) -> Envelope<Command> {
    Envelope { version: JOURNAL_VERSION, id, body: cmd.clone() }
}

/// Drops every `SetParam` that a later `SetParam` for the same bus and
/// parameter overrides, before replay: a long drag leaves hundreds of records,
/// and replayed values queue for the plugin's audio side, which does not run
/// yet. Edits are not moved across a change of their bus's chain or a state load
/// on it (the same reference can mean another effect before it), nor across
/// buses being added or removed.
pub fn collapse_params(cmds: Vec<Command>) -> Vec<Command> {
    use std::collections::HashSet;
    let mut seen: HashSet<(confluence_api::BusRef, u32)> = HashSet::new();
    // A later move of the same macro sets the same parameters again, unless
    // what it is linked to changed in between.
    let mut macros: HashSet<(confluence_api::BusRef, u8)> = HashSet::new();
    let mut keep = vec![true; cmds.len()];
    for (i, c) in cmds.iter().enumerate().rev() {
        match c {
            // A later edit of the same parameter was already seen: this one is overridden.
            Command::SetParam { bus, param, .. } if !seen.insert((*bus, *param)) => keep[i] = false,
            Command::SetMacro { bus, index, .. } if !macros.insert((*bus, *index)) => keep[i] = false,
            Command::EditMacro { bus, .. } | Command::PutMacro { bus, .. } => {
                macros.retain(|(b, _)| b.bus() != bus.bus());
            }
            Command::LoadPlugin { bus, .. }
            | Command::LoadBuiltin { bus, .. }
            | Command::UnloadPlugin { bus }
            | Command::SetPluginState { bus, .. }
            | Command::InsertEffect { bus, .. }
            | Command::MoveEffect { bus, .. }
            | Command::ClearChain { bus } => {
                seen.retain(|(b, _)| b.bus() != bus.bus());
                macros.retain(|(b, _)| b.bus() != bus.bus());
            }
            Command::AddBus { .. } | Command::RemoveSlot { .. } => {
                seen.clear();
                macros.clear();
            }
            _ => {}
        }
    }
    cmds.into_iter().zip(keep).filter_map(|(c, k)| k.then_some(c)).collect()
}

/// Drops every soundboard record a later one for the same pad overrides,
/// before replay: a journaled edit is the whole pad (stored as `PutSoundPad`),
/// so a long editing session leaves hundreds, each of which would decode the
/// file again and queue another clip for an audio side that does not run yet
/// (a full mailbox drops them, leaving pads that look loaded and are silent).
/// What a pad ends as is its last record, a load or a removal; ducking keeps
/// its last setting too.
pub fn collapse_soundboard(cmds: Vec<Command>) -> Vec<Command> {
    use std::collections::HashSet;
    let mut seen: HashSet<u32> = HashSet::new();
    let mut ducking = false;
    let mut keep = vec![true; cmds.len()];
    for (i, c) in cmds.iter().enumerate().rev() {
        match c {
            Command::LoadSoundClip { pad } | Command::PutSoundPad { pad } | Command::EditSoundPad { pad }
                if !seen.insert(pad.id) =>
            {
                keep[i] = false;
            }
            Command::RemoveSoundClip { id } if !seen.insert(*id) => keep[i] = false,
            Command::SetDucking { .. } if ducking => keep[i] = false,
            Command::SetDucking { .. } => ducking = true,
            _ => {}
        }
    }
    cmds.into_iter().zip(keep).filter_map(|(c, k)| k.then_some(c)).collect()
}

pub struct Journal {
    path: PathBuf,
    file: File,
    next_id: u32,
    /// Held open without sharing for the journal's lifetime (single writer).
    _lock: File,
}

/// Windows ERROR_SHARING_VIOLATION: another process holds the lock file.
const ERROR_SHARING_VIOLATION: i32 = 32;

fn lock(path: &Path) -> io::Result<File> {
    let lock_path = path.with_extension("lock");
    let mut opts = OpenOptions::new();
    opts.read(true).write(true).create(true).truncate(false);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        opts.share_mode(0);
    }
    opts.open(&lock_path).map_err(|e| {
        if e.raw_os_error() == Some(ERROR_SHARING_VIOLATION) {
            io::Error::new(io::ErrorKind::WouldBlock, format!("journal {} is in use by another engine", path.display()))
        } else {
            e
        }
    })
}

impl Journal {
    /// Opens (creating if needed) the journal and returns it with the commands
    /// to replay, oldest first.
    pub fn open(path: &Path) -> io::Result<(Journal, Vec<Command>)> {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        let lock = lock(path)?;
        let mut file = OpenOptions::new().read(true).write(true).create(true).truncate(false).open(path)?;
        let mut commands = Vec::new();
        // Every complete record, decoded or not: the next append's id.
        let mut records = 0u32;
        // The end of the last complete record: a torn tail is cut back to it.
        let mut complete_len = 0u64;
        {
            let mut reader = BufReader::new(&mut file);
            loop {
                // Records from older engines, and from engines that tagged them
                // with their API version, are all valid commands. A record this
                // build cannot decode (a newer engine's command, e.g.
                // LoadBuiltin in a v27 build) is skipped rather than taken for
                // the end: the records after it are still good. Only a torn
                // frame stops the replay.
                match read_frame::<_, Envelope<Command>>(&mut reader) {
                    Ok(Some(env)) => {
                        complete_len = reader.stream_position()?;
                        records = records.wrapping_add(1);
                        if (1..=API_VERSION).contains(&env.version) {
                            commands.push(env.body);
                        }
                    }
                    Ok(None) => break,
                    Err(FrameError::Io(e)) if e.kind() != io::ErrorKind::UnexpectedEof => return Err(e),
                    // A torn tail, or a length that cannot be trusted.
                    Err(FrameError::Io(_)) | Err(FrameError::TooLarge(_)) => break,
                    // The frame was read whole but its body did not decode:
                    // keep it (a newer engine may still read it) and go on.
                    Err(FrameError::Decode(_)) | Err(FrameError::Version(_)) => {
                        complete_len = reader.stream_position()?;
                        records = records.wrapping_add(1);
                    }
                }
            }
        }
        file.set_len(complete_len)?;
        file.seek(SeekFrom::End(0))?;
        let next_id = records;
        Ok((Journal { path: path.to_path_buf(), file, next_id, _lock: lock }, commands))
    }

    /// Appends a mutating command and flushes it to the OS.
    /// The journal file's size in bytes.
    pub fn size(&self) -> u64 {
        self.file.metadata().map(|m| m.len()).unwrap_or(0)
    }

    pub fn append(&mut self, cmd: &Command) -> io::Result<()> {
        write_frame(&mut self.file, &record(self.next_id, cmd)).map_err(io::Error::other)?;
        self.next_id = self.next_id.wrapping_add(1);
        Ok(())
    }

    /// Atomically replaces the journal with `state` (e.g. one SetPoint per live point).
    pub fn compact(&mut self, state: &[Command]) -> io::Result<()> {
        let tmp = self.path.with_extension("tmp");
        {
            let mut out = File::create(&tmp)?;
            for (i, cmd) in state.iter().enumerate() {
                write_frame(&mut out, &record(i as u32, cmd)).map_err(io::Error::other)?;
            }
            out.flush()?;
            out.sync_all()?;
        }
        fs::rename(&tmp, &self.path)?;
        self.file = OpenOptions::new().read(true).append(true).open(&self.path)?;
        self.next_id = state.len() as u32;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(i: u32) -> Command {
        Command::SetPoint { input: i, output: i, gain_db: -3.0, mute: false, invert: false }
    }

    /// Existing users' journals were written with protocol version 1: they
    /// must replay after the bump, not be judged corrupt and truncated.
    #[test]
    fn runs_of_parameter_edits_collapse_to_their_last_value() {
        use confluence_api::BusRef;
        let p = |at, param, value| Command::SetParam { bus: BusRef::At(at), param, value };
        let load = |at| Command::LoadPlugin { bus: BusRef::At(at), path: "x.clap".into(), plugin_id: "x".into() };
        let cmds = vec![
            load(8),
            p(8, 1, -1.0),
            p(8, 2, 0.5),
            p(8, 1, -2.0),
            p(4, 1, -7.0), // another bus: its own run
            p(8, 1, -3.0),
            load(8), // a reload: edits before it stay before it
            p(8, 1, -4.0),
            p(8, 1, -5.0),
        ];
        assert_eq!(
            collapse_params(cmds),
            vec![load(8), p(8, 2, 0.5), p(4, 1, -7.0), p(8, 1, -3.0), load(8), p(8, 1, -5.0)]
        );
    }

    /// Hundreds of edits of one pad replay as one load: the last state wins.
    #[test]
    fn parameter_edits_are_not_collapsed_across_a_change_of_their_chain() {
        use confluence_api::BusRef;
        let set = |bus, value| Command::SetParam { bus, param: 1, value };
        let (first, other) = (BusRef::At(8), BusRef::AtFx(8, 1));
        let cmds = vec![
            set(first, 1.0),
            set(other, 2.0),
            set(first, 3.0),
            Command::MoveEffect { bus: other, position: 0 },
            // Now the plain reference means the other effect.
            set(first, 4.0),
            set(BusRef::At(10), 5.0),
        ];
        assert_eq!(collapse_params(cmds.clone()), cmds[1..], "only an edit nothing happened after goes");
    }

    #[test]
    fn runs_of_macro_moves_collapse_unless_their_links_changed() {
        let bus = confluence_api::BusRef::At(8);
        let turn = |index, value| Command::SetMacro { bus, index, value };
        let set = Command::SetParam { bus, param: 1, value: 3.0 };
        let edit = Command::EditMacro { bus, index: 0, name: None, links: Vec::new() };
        let cmds =
            vec![turn(0, 0.1), turn(1, 0.1), turn(0, 0.2), set.clone(), edit.clone(), turn(0, 0.3), turn(0, 0.4)];
        // An edit can take a link from any macro of the bus.
        assert_eq!(collapse_params(cmds), [turn(1, 0.1), turn(0, 0.2), set, edit, turn(0, 0.4)]);
    }

    #[test]
    fn runs_of_soundboard_edits_collapse_to_their_last_state() {
        use confluence_api::{DuckSettings, SoundPad};
        let pad = |id, name: &str| Command::PutSoundPad {
            pad: Box::new(SoundPad { id, name: name.into(), path: "x.wav".into(), ..SoundPad::default() }),
        };
        let mut cmds = vec![pad(1, "one"), pad(2, "two")];
        for i in 0..300 {
            cmds.push(pad(1, &format!("one {i}")));
        }
        cmds.push(Command::SetDucking { ducking: DuckSettings::default() });
        cmds.push(Command::SetDucking { ducking: DuckSettings { depth_db: -6.0, ..DuckSettings::default() } });
        cmds.push(Command::RemoveSoundClip { id: 2 });
        let out = collapse_soundboard(cmds);
        assert_eq!(out.len(), 3, "{out:?}");
        assert!(matches!(&out[0], Command::PutSoundPad { pad } if pad.id == 1 && pad.name == "one 299"));
        assert!(matches!(&out[1], Command::SetDucking { ducking } if ducking.depth_db == -6.0));
        assert_eq!(out[2], Command::RemoveSoundClip { id: 2 });
    }

    #[test]
    fn a_journal_reports_its_size_and_compaction_shrinks_it() {
        let dir = tempfile::tempdir().unwrap();
        let (mut j, _) = Journal::open(&dir.path().join("j.bin")).unwrap();
        let empty = j.size();
        for i in 0..100 {
            j.append(&set(i)).unwrap();
        }
        let full = j.size();
        assert!(full > empty + 100, "{empty} → {full}");
        j.compact(&[set(1)]).unwrap();
        assert!(j.size() < full);
    }

    #[test]
    fn a_version_1_journal_still_replays() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("journal.bin");
        {
            let mut f = File::create(&path).unwrap();
            write_frame(&mut f, &Envelope { version: 1, id: 0, body: set(1) }).unwrap();
        }
        let (_journal, replay) = Journal::open(&path).unwrap();
        assert_eq!(replay, vec![set(1)]);
        assert!(fs::metadata(&path).unwrap().len() > 0, "not truncated");
    }

    /// The bytes an engine before instruments (API 32) wrote, not made by this
    /// build: they mean what they meant, and new commands go after them.
    #[test]
    fn a_journal_from_before_instruments_still_replays() {
        use confluence_api::{Action, ActionList, Trigger};
        let records: [&[u8]; 4] = [
            // SetPoint 0 to 8 at -6 dB, inverted
            &[1, 1, 0, 0, 8, 0, 0, 0xC0, 0xC0, 0, 1],
            // AddBus "FX" of 2 channels at 8 and 8
            &[1, 2, 11, 2, b'F', b'X', 2, 1, 8, 1, 8],
            // PutActionList "A" on marker "M": wait 100 ms
            &[1, 3, 63, 1, b'A', 2, 1, b'M', 1, 4, 100],
            // InsertEffect on the bus at 8, last: the built-in "eq", key 3
            &[1, 4, 97, 1, 8, 9, 0, 2, b'e', b'q', 1, 3],
        ];
        let want = vec![
            Command::SetPoint { input: 0, output: 8, gain_db: -6.0, mute: false, invert: true },
            Command::AddBus { name: "FX".into(), channels: 2, first_input: Some(8), first_output: Some(8) },
            Command::PutActionList {
                list: ActionList {
                    name: "A".into(),
                    trigger: Trigger::Marker("M".into()),
                    actions: vec![Action::Wait { ms: 100 }],
                },
            },
            Command::InsertEffect {
                bus: confluence_api::BusRef::At(8),
                position: 9,
                source: confluence_api::EffectSource::Builtin { name: "eq".into() },
                key: Some(3),
            },
        ];
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("journal.bin");
        let mut f = File::create(&path).unwrap();
        for r in records {
            f.write_all(&(r.len() as u32).to_le_bytes()).unwrap();
            f.write_all(r).unwrap();
        }
        drop(f);
        let newer = Command::SetNoteInput { bus: confluence_api::BusRef::At(8), input: Some(Default::default()) };
        {
            let (mut j, replay) = Journal::open(&path).unwrap();
            assert_eq!(replay, want);
            j.append(&newer).unwrap();
        }
        let (_, replay) = Journal::open(&path).unwrap();
        assert_eq!(replay, [want, vec![newer]].concat());
    }

    /// The journal keeps its own format version, so an API bump does not stop
    /// an older engine from reading it (rolling back must not lose routes).
    #[test]
    fn records_are_written_in_the_journal_format_version() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("journal.bin");
        {
            let (mut j, _) = Journal::open(&path).unwrap();
            j.append(&set(1)).unwrap();
            j.compact(&[set(2)]).unwrap();
            j.append(&set(3)).unwrap();
        }
        let mut f = BufReader::new(File::open(&path).unwrap());
        let mut n = 0;
        while let Some(env) = confluence_api::read_frame::<_, Envelope<Command>>(&mut f).unwrap() {
            assert_eq!(env.version, JOURNAL_VERSION);
            n += 1;
        }
        assert_eq!((n, JOURNAL_VERSION), (2, 1));
    }

    #[test]
    fn appended_commands_replay_in_order() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("j.bin");
        {
            let (mut j, replay) = Journal::open(&path).unwrap();
            assert!(replay.is_empty());
            j.append(&set(1)).unwrap();
            j.append(&Command::RemovePoint { input: 1, output: 1 }).unwrap();
        }
        let (_, replay) = Journal::open(&path).unwrap();
        assert_eq!(replay, vec![set(1), Command::RemovePoint { input: 1, output: 1 }]);
    }

    /// A v27 engine (or any older one) meeting a newer record it cannot
    /// decode must skip it, not cut the journal there. `LoadBuiltin` is
    /// exactly such a record for a v27 decoder: it was appended to `Command`.
    #[test]
    fn an_undecodable_record_is_skipped_not_a_torn_tail() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("j.bin");
        let before = Envelope { version: 1, id: 0, body: set(1) };
        let after = Envelope { version: 1, id: 2, body: set(2) };
        let mut f = File::create(&path).unwrap();
        write_frame(&mut f, &before).unwrap();
        // A well-formed frame whose Command variant an older build does not
        // know: version 1, id 1, variant 200 (a v27 build has no LoadBuiltin).
        let envelope = [1u8, 1, 200, 1];
        f.write_all(&(envelope.len() as u32).to_le_bytes()).unwrap();
        f.write_all(&envelope).unwrap();
        write_frame(&mut f, &after).unwrap();
        let len = fs::metadata(&path).unwrap().len();
        f.flush().unwrap();
        drop(f);

        let (mut j, replay) = Journal::open(&path).unwrap();
        assert_eq!(replay, vec![set(1), set(2)], "the record after the unknown one survives");
        assert_eq!(fs::metadata(&path).unwrap().len(), len, "the unknown record is kept, not truncated");
        j.append(&set(3)).unwrap();
        drop(j);
        let (_, replay) = Journal::open(&path).unwrap();
        assert_eq!(replay, vec![set(1), set(2), set(3)]);
    }

    #[test]
    fn torn_tail_is_discarded_and_appending_continues() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("j.bin");
        {
            let (mut j, _) = Journal::open(&path).unwrap();
            j.append(&set(1)).unwrap();
            j.append(&set(2)).unwrap();
        }
        let len = fs::metadata(&path).unwrap().len();
        OpenOptions::new().write(true).open(&path).unwrap().set_len(len - 2).unwrap();
        {
            let (mut j, replay) = Journal::open(&path).unwrap();
            assert_eq!(replay, vec![set(1)]);
            j.append(&set(3)).unwrap();
        }
        let (_, replay) = Journal::open(&path).unwrap();
        assert_eq!(replay, vec![set(1), set(3)]);
    }

    #[test]
    fn compact_replaces_history_atomically() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("j.bin");
        let (mut j, _) = Journal::open(&path).unwrap();
        for i in 0..10 {
            j.append(&set(i)).unwrap();
        }
        j.compact(&[set(9)]).unwrap();
        j.append(&set(10)).unwrap();
        drop(j);
        let (_, replay) = Journal::open(&path).unwrap();
        assert_eq!(replay, vec![set(9), set(10)]);
    }

    #[test]
    fn a_journal_has_a_single_writer() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("j.bin");
        let (mut first, _) = Journal::open(&path).unwrap();
        let err = Journal::open(&path).err().expect("second open must fail while the first is alive");
        assert!(err.to_string().contains("in use"), "{err}");
        first.append(&set(1)).unwrap();
        first.compact(&[set(1)]).unwrap();
        drop(first);
        let (_, replay) = Journal::open(&path).unwrap();
        assert_eq!(replay, vec![set(1)], "released on drop, and compaction still works under the lock");
    }
}
