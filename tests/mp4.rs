// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! What MP4 files say about their tracks, with the ones of `tests/mp4`, which are tones made for this (see its README)

use nepantla_codecs::mp4::{tracks, Edit, Track, Trim};
use nepantla_codecs::Error;
use std::io::Cursor;

fn file(name: &str) -> Vec<u8> {
    std::fs::read(format!("{}/tests/mp4/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

fn only(data: &[u8]) -> Track {
    let mut tracks = tracks(Cursor::new(data)).unwrap();
    assert_eq!(tracks.len(), 1);
    tracks.remove(0)
}

fn place(data: &[u8], kind: &[u8; 4]) -> usize {
    data.windows(4).position(|w| w == kind).unwrap() + 4
}

#[test]
fn it_says_what_the_encoder_added() {
    let data = file("edits.m4a");
    let track = only(&data);
    assert_eq!((track.id, &track.handler, &track.codec, track.timescale), (1, b"soun", b"mp4a", 44_100));
    assert_eq!((track.duration, &track.edits[..]), (22_050 + 1024, &[edit(500, Some(1024))][..]));
    assert_eq!(track.trim(), Some(Trim { delay: 1024, padding: Some(0) }));

    // Shorter: what is left is filling. The length is in milliseconds
    let mut shorter = data.clone();
    let list = place(&data, b"elst") + 8;
    shorter[list..list + 4].copy_from_slice(&400u32.to_be_bytes());
    assert_eq!(only(&shorter).trim(), Some(Trim { delay: 1024, padding: Some(4410) }));
    // At another speed it is not what an encoder does
    let mut faster = data.clone();
    faster[list + 9] = 2;
    assert_eq!(only(&faster).trim(), None);

    // In fragments it does not say how long it is
    let track = only(&file("fragments.m4a"));
    assert_eq!((track.duration, track.trim()), (0, Some(Trim { delay: 1024, padding: None })));
    // Nothing was added here
    assert!(matches!(only(&file("none.m4a")).trim(), None | Some(Trim { delay: 0, padding: Some(0) })));
}

fn edit(duration: u64, start: Option<u64>) -> Edit {
    Edit { duration, start, normal_speed: true }
}

/// With some silence before, and with more than a part
#[test]
fn an_edit_list_can_be_other_things() {
    let data = file("edits.m4a");
    let entry = |duration: u32, start: i32| [duration.to_be_bytes(), start.to_be_bytes(), [0, 1, 0, 0]].concat();
    let with = |entries: &[Vec<u8>]| {
        // In place of the one it has, with the sizes of what it is in
        let (start, more) = (place(&data, b"elst"), 12 * (entries.len() - 1));
        let mut new = data.clone();
        new[start + 4..start + 8].copy_from_slice(&(entries.len() as u32).to_be_bytes());
        new.splice(start + 8..start + 20, entries.concat());
        for kind in [b"moov", b"trak", b"edts", b"elst"] {
            let at = place(&data, kind) - 8;
            let size = u32::from_be_bytes(new[at..at + 4].try_into().unwrap()) + more as u32;
            new[at..at + 4].copy_from_slice(&size.to_be_bytes());
        }
        only(&new)
    };
    let track = with(&[entry(100, -1), entry(500, 1024)]);
    assert_eq!(track.edits, [edit(100, None), edit(500, Some(1024))]);
    assert_eq!(track.trim(), Some(Trim { delay: 1024, padding: Some(0) }));
    assert_eq!(with(&[entry(100, 0), entry(200, 9000)]).trim(), None);
}

#[test]
fn what_is_not_right_is_an_error_and_never_a_panic() {
    let not = Err(Error::Invalid("that is not an MP4 file"));
    assert_eq!(tracks(Cursor::new([])), not);
    assert_eq!(tracks(Cursor::new([0; 5000])), not);
    let mut random = 0x1234_5678u32;
    let mut next = move || {
        random ^= random << 13;
        random ^= random >> 17;
        random ^= random << 5;
        random as usize
    };
    for _ in 0..2000 {
        let mut data = file(["edits.m4a", "fragments.m4a", "none.m4a"][next() % 3]);
        let moov = place(&data, b"moov");
        for _ in 0..1 + next() % 8 {
            let at = moov - 8 + next() % 700;
            if let Some(byte) = data.get_mut(at) {
                *byte = [next() as u8, 0, 0xff][next() % 3];
            }
        }
        data.truncate(if next() % 4 == 0 { next() % data.len() } else { data.len() });
        if let Ok(tracks) = tracks(Cursor::new(data)) {
            assert!(tracks.iter().filter_map(|t| t.trim()).all(|t| t.padding.is_none_or(|p| p < u64::MAX)));
        }
    }
}

/// Boxes inside boxes with no end used to take all the stack, and that closes the program
#[test]
fn boxes_can_not_go_down_without_end() {
    for kind in [b"mdia", b"edts", b"minf", b"stbl"] {
        let mut data = Vec::new();
        for _ in 0..200_000 {
            data.extend((0u32).to_be_bytes()); // Until the end of the one it is in
            data.extend(kind);
        }
        let mut whole = [&8u32.to_be_bytes()[..], b"ftyp"].concat();
        for (kind, more) in [(b"moov", 8), (b"trak", 0)] {
            whole.extend((data.len() as u32 + 8 + more).to_be_bytes());
            whole.extend(kind);
        }
        whole.extend(&data);
        assert_eq!(only(&whole), Track::default());
    }
}
