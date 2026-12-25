// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Matroska with the files of `tests/matroska`, which are tones and noise made for this (see its README), and with other
//! ones made here

use nepantla_codecs::matroska::{Audio, Packet, Reader, TrackKind};
use nepantla_codecs::Error;
use std::io::Cursor;

fn file(name: &str) -> Vec<u8> {
    std::fs::read(format!("{}/tests/matroska/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

fn open(data: &[u8]) -> Reader<Cursor<&[u8]>> {
    Reader::open(Cursor::new(data)).unwrap()
}

/// All the packets that are left, and how many errors there are among them
fn rest(reader: &mut Reader<Cursor<&[u8]>>) -> (Vec<Packet>, usize) {
    let (mut all, mut errors) = (Vec::new(), 0);
    loop {
        match reader.next_packet() {
            Ok(Some(packet)) => all.push(packet),
            Ok(None) => return (all, errors),
            Err(_) => errors += 1,
        }
    }
}

/// The same packets as ffprobe finds, in files of ffmpeg, with an index and without it, and of mkvmerge
#[test]
fn it_reads_the_tracks_and_the_packets() {
    let audio = |sample_rate, channels, bits| Some(Audio { sample_rate, channels, bits });
    for (name, codec, private, format, unit, duration, count, bytes, delay) in [
        ("index.mka", "A_FLAC", 42, audio(8_000.0, 1, Some(16)), 1_000_000, Some(12_000.0), 167, 42_510, 0),
        ("pipe.mka", "A_FLAC", 42, audio(8_000.0, 1, Some(16)), 1_000_000, None, 167, 42_510, 0),
        ("aac_mkvmerge.mka", "A_AAC", 5, audio(44_100.0, 2, None), 22_674, Some(46_083.0), 45, 15_766, 0),
        ("opus_mkvmerge.webm", "A_OPUS", 19, audio(48_000.0, 2, None), 20_832, Some(48_315.0), 51, 20_378, 6_500_000),
    ] {
        let data = file(name);
        let mut reader = open(&data);
        let [track] = reader.tracks() else { panic!("{name}") };
        assert_eq!(
            (track.number, track.kind, &track.codec[..], track.private.len()),
            (1, TrackKind::Audio, codec, private)
        );
        assert_eq!(
            (track.audio, track.delay, track.encoded, track.default),
            (format, delay, false, name.contains("mkvmerge")),
            "{name}"
        );
        assert_eq!((reader.time_unit(), reader.duration().map(f64::round)), (unit, duration), "{name}");
        let (packets, errors) = rest(&mut reader);
        let size: usize = packets.iter().map(|p| p.data.len()).sum();
        assert_eq!((packets.len(), size, errors), (count, bytes, 0), "{name}");
        assert!(packets.windows(2).all(|p| p[0].time <= p[1].time) && packets[0].time == 0, "{name}");
    }
    // The end that is not of the audio, and how long each frame is if the track says it
    let opus = rest(&mut open(&file("opus_mkvmerge.webm"))).0;
    assert!(opus[..50].iter().all(|p| p.padding == 0) && opus[50].padding == 13_500_000, "{}", opus[50].padding);
    let aac = rest(&mut open(&file("aac_mkvmerge.mka"))).0;
    let sample = |time: i64| time as f64 * 22_674e-9 * 44_100.0;
    let right = |i: usize, p: &Packet| (sample(p.time) - 1024.0 * i as f64).abs() < 1.0 && p.duration == 1024;
    assert!(aac.iter().enumerate().all(|(i, p)| right(i, p)));
}

/// From any place to any other one: to the packet that is being heard then
#[test]
fn it_seeks_to_the_exact_packet() {
    for name in ["index.mka", "pipe.mka", "aac_mkvmerge.mka", "opus_mkvmerge.webm"] {
        let data = file(name);
        let mut reader = open(&data);
        let all = rest(&mut reader).0;
        let end = reader.duration().map_or(12_000, |d| d as i64);
        for time in (0..end).step_by(end as usize / 97).chain([end, 1, 0]) {
            let i = all.iter().rposition(|p| p.time <= time).unwrap();
            // The first one of those that have the same time
            let i = all.iter().position(|p| p.time == all[i].time).unwrap();
            assert_eq!(reader.seek(1, time), Ok(Some(all[i].time)), "{name}: {time}");
            let left = if time % 5 == 0 { rest(&mut reader).0 } else { vec![reader.next_packet().unwrap().unwrap()] };
            assert!(all[i..].starts_with(&left) && (time % 5 != 0 || left.len() == all.len() - i), "{name}: {time}");
        }
        if name != "pipe.mka" {
            assert_eq!(reader.seek(1, end + 100), Ok(None), "{name}");
        }
        assert_eq!(reader.seek(7, 100), Ok(None), "{name}: there is no such track");
        // The index can point anywhere
        assert_eq!(reader.seek(1, -5), Ok(Some(0)), "{name}");
    }
}

#[test]
fn a_file_that_is_cut_or_damaged_has_what_is_left_of_it() {
    for name in ["index.mka", "pipe.mka", "opus_mkvmerge.webm"] {
        let data = file(name);
        let mut reader = open(&data);
        let all = rest(&mut reader).0;
        assert!(!reader.is_cut(), "{name}");
        // (the first block of mkvmerge ends after the 30%)
        for percent in [30, 60, 95].into_iter().filter(|p| *p > 30 || !name.contains("mkvmerge")) {
            let cut = &data[..data.len() * percent / 100];
            let mut reader = open(cut);
            let (left, errors) = rest(&mut reader);
            assert!(
                errors == 0 && all.starts_with(&left) && left.len() * 100 / all.len() >= percent - 25,
                "{name}: {percent}"
            );
            assert!(reader.is_cut(), "{name}: {percent}");
            let middle = &left[left.len() / 2];
            assert_eq!(reader.seek(1, middle.time), Ok(Some(middle.time)));
        }
    }
    // Some bytes in the middle of the second cluster: the third one is there
    let mut data = file("index.mka");
    let all = rest(&mut open(&data)).0;
    let clusters: Vec<_> = (0..data.len() - 4).filter(|i| data[*i..].starts_with(&[0x1f, 0x43, 0xb6, 0x75])).collect();
    assert_eq!(clusters.len(), 3);
    data[clusters[1] + 3000..clusters[1] + 3600].fill(0);
    let mut reader = open(&data);
    let (left, errors) = rest(&mut reader);
    assert!(
        errors > 0 && left.len() < all.len() - 3 && left.last() == all.last(),
        "{errors} errors, {} packets",
        left.len()
    );
    let after = all.iter().filter(|p| p.time > 10_000).count();
    assert!(left[left.len() - after..] == all[all.len() - after..]);
}

/// An element: its type as it is written, and its size with 8 bytes, or without it
fn element(id: &[u8], data: &[u8]) -> Vec<u8> {
    [id, &[1], &(data.len() as u64).to_be_bytes()[1..], data].concat()
}

/// A file with a track of audio, with `more` in it, and one of video, and with these clusters: their times and their blocks
fn build(more: &[u8], clusters: &[(u8, Vec<Vec<u8>>)], live: bool) -> Vec<u8> {
    let entry = |number: u8, kind: u8, codec: &[u8], more: &[u8]| {
        element(
            &[0xae],
            &[&element(&[0xd7], &[number])[..], &element(&[0x83], &[kind]), &element(&[0x86], codec), more].concat(),
        )
    };
    let sound = element(&[0xe1], &[element(&[0xb5], &48_000f32.to_be_bytes()), element(&[0x9f], &[2])].concat());
    let tracks = [entry(1, 1, b"V_VP9", &[]), entry(2, 2, b"A_AC3", &[&sound, more].concat())].concat();
    let mut segment = [element(&[0xec], &[0; 9]), element(&[0x16, 0x54, 0xae, 0x6b], &tracks)].concat();
    for (time, blocks) in clusters {
        let inside = [&element(&[0xe7], &[*time])[..], &blocks.concat()].concat();
        let id = [0x1f, 0x43, 0xb6, 0x75];
        // Live, nobody knows how large it is going to be
        segment.extend(if live { [&id[..], &[0xff], &inside].concat() } else { element(&id, &inside) });
    }
    let id = [0x18, 0x53, 0x80, 0x67];
    let segment = if live { [&id[..], &[1], &[0xff; 7], &segment].concat() } else { element(&id, &segment) };
    [element(&[0x1a, 0x45, 0xdf, 0xa3], &element(&[0x42, 0x82], b"matroska")), segment].concat()
}

fn block(track: u8, time: i16, flags: u8, data: &[u8]) -> Vec<u8> {
    element(&[0xa3], &[&[0x80 | track][..], &time.to_be_bytes(), &[flags], data].concat())
}

/// The three ways of putting some frames in a block
#[test]
fn it_undoes_the_lacing() {
    let frames = [vec![1; 300], vec![2; 5], vec![3; 255], vec![4; 40]];
    let all = frames.concat();
    // 300, then -295, and then +250, in numbers of 2 bytes
    let ebml =
        [&[3, 0x41, 0x2c][..], &(0x4000u16 + 8191 - 295).to_be_bytes(), &(0x4000u16 + 8191 + 250).to_be_bytes(), &all]
            .concat();
    let xiph = [&[3, 255, 45, 5, 255, 0][..], &all].concat();
    let fixed = [&[3][..], &[7; 80]].concat();
    let whole = element(
        &[0xa0],
        &[element(&[0xa1], &[&[0x82, 0, 9, 2][..], &xiph].concat()), element(&[0x9b], &[10])].concat(),
    );
    let blocks = vec![block(2, -3, 6, &ebml), block(1, 0, 0, b"image"), block(2, 5, 4, &fixed), whole];
    for live in [false, true] {
        let data = build(&[], &[(100, blocks.clone()), (200, vec![block(2, 0, 0, b"last")])], live);
        let mut reader = open(&data);
        assert_eq!(reader.tracks().iter().map(|t| t.kind).collect::<Vec<_>>(), [TrackKind::Video, TrackKind::Audio]);
        let (packets, errors) = rest(&mut reader);
        assert_eq!((packets.len(), errors), (14, 0));
        assert!(
            packets[..4].iter().map(|p| &p.data).eq(&frames)
                && packets[..4].iter().all(|p| (p.track, p.time) == (2, 97))
        );
        assert_eq!((packets[4].track, packets[4].time, &packets[4].data[..]), (1, 100, &b"image"[..]));
        assert!(packets[5..9].iter().all(|p| p.data == [7; 20] && p.time == 105));
        assert!(packets[9..13].iter().map(|p| &p.data).eq(&frames));
        let times: Vec<_> = packets[9..13].iter().map(|p| (p.time, p.duration)).collect();
        assert_eq!(times, [(109, 2), (111, 3), (114, 2), (116, 3)]);
        // Without an index
        for (time, found, first) in
            [(0, 97, 0), (104, 97, 0), (105, 105, 5), (112, 111, 10), (199, 116, 12), (230, 200, 13)]
        {
            assert_eq!(reader.seek(2, time), Ok(Some(found)), "{time}");
            assert_eq!(reader.next_packet(), Ok(Some(packets[first].clone())), "{time}");
        }
    }
}

/// The packet of a track that is being heard can be in a cluster that is before the one of that time
#[test]
fn it_seeks_with_other_tracks_in_the_middle() {
    let audio = |time| block(2, time, 0, &[time as u8]);
    let video = || block(1, 0, 0, b"image");
    let clusters =
        [(0, vec![audio(0), audio(40)]), (50, vec![video()]), (70, vec![video(), audio(20)]), (100, vec![audio(0)])];
    for live in [false, true] {
        let data = build(&[], &clusters, live);
        let mut reader = open(&data);
        for (time, found) in
            [(0, 0), (39, 0), (40, 40), (55, 40), (75, 40), (89, 40), (90, 90), (99, 90), (100, 100), (120, 100)]
        {
            assert_eq!(reader.seek(2, time), Ok(Some(found)), "{time}");
            assert_eq!(
                reader.next_packet().unwrap().unwrap().data,
                [if found == 90 { 20 } else { found as u8 % 100 }],
                "{time}"
            );
        }
    }
}

/// What goes next to the packets, also from a file that is cut short and from one that has it at the end
#[test]
fn it_gives_the_file_without_its_packets() {
    let has = |all: &[u8], what: &[u8]| all.windows(what.len()).filter(|w| *w == what).count();
    for name in ["index.mka", "pipe.mka", "aac_mkvmerge.mka", "opus_mkvmerge.webm"] {
        let data = file(name);
        let small = open(&data).without_packets().unwrap();
        assert!(small.len() < 6_000 && has(&small, &[0x12, 0x54, 0xc3, 0x67]) == 1, "{name}: {}", small.len());
        let (whole, mut again) = (open(&data), open(&small));
        assert_eq!((whole.tracks(), whole.duration()), (again.tracks(), again.duration()), "{name}");
        assert_eq!(rest(&mut again), (vec![], 0), "{name}");
        assert_eq!(again.without_packets().unwrap(), small, "{name}");
        // These two have their tags before the packets
        if !name.contains("mkvmerge") {
            assert_eq!(open(&data[..data.len() / 2]).without_packets().unwrap(), small, "{name}");
        }
    }
}

/// Old versions of mkvmerge took out what all the frames of a track have in common
#[test]
fn it_puts_back_what_was_stripped() {
    let encoding = |algorithm: u8| {
        let compression = [element(&[0x42, 0x54], &[algorithm]), element(&[0x42, 0x55], &[0x0b, 0x77])].concat();
        element(&[0x6d, 0x80], &element(&[0x62, 0x40], &element(&[0x50, 0x34], &compression)))
    };
    let blocks = [(0, vec![block(2, 0, 0, b"frame")])];
    let data = build(&encoding(3), &blocks, false);
    let mut reader = open(&data);
    assert!(!reader.tracks()[1].encoded);
    assert_eq!(reader.next_packet().unwrap().unwrap().data, b"\x0b\x77frame");
    assert!(open(&build(&encoding(0), &blocks, false)).tracks()[1].encoded, "zlib is not here");
}

/// A cluster that says that it ends before its own time made the search go back forever
#[test]
fn it_seeks_in_a_file_with_damage() {
    let good = file("pipe.mka");
    let all = rest(&mut open(&good)).0;
    let clusters: Vec<_> = (0..good.len() - 4).filter(|i| good[*i..].starts_with(&[0x1f, 0x43, 0xb6, 0x75])).collect();
    assert!(clusters.len() > 2);
    for cluster in &clusters {
        let mut data = good.clone();
        // Its size, in as many bytes as it had
        let bytes = data[cluster + 4].leading_zeros() as usize + 1;
        data[cluster + 4] = 1 << (8 - bytes);
        data[cluster + 5..cluster + 4 + bytes].fill(0);
        // Nothing is lost
        assert_eq!(rest(&mut open(&data)), (all.clone(), 0));
        for i in [0, all.len() / 3, all.len() - 1] {
            assert_eq!(open(&data).seek(1, all[i].time), Ok(Some(all[i].time)));
        }
        // With a size that is too small, at least it ends
        data[cluster + 3 + bytes] = 2;
        for time in (0..12_000).step_by(1000) {
            let _ = open(&data).seek(1, time);
        }
    }
    // What is after the damage can be reached, with an index and without it
    for name in ["pipe.mka", "index.mka"] {
        let mut data = file(name);
        let clusters: Vec<_> =
            (0..data.len() - 4).filter(|i| data[*i..].starts_with(&[0x1f, 0x43, 0xb6, 0x75])).collect();
        data[clusters[1] + 3000..clusters[1] + 3600].fill(0);
        let last = &all[all.len() - 2];
        let mut reader = open(&data);
        assert_eq!(reader.seek(1, last.time), Ok(Some(last.time)), "{name}");
        assert_eq!(rest(&mut reader).0, all[all.len() - 2..], "{name}");
        let mut reader = open(&data);
        let early = &all[3];
        assert_eq!(reader.seek(1, early.time), Ok(Some(early.time)), "{name}");
    }
}

#[test]
fn what_is_not_right_is_an_error_and_never_a_panic() {
    let error = |data: &[u8]| Reader::open(Cursor::new(data)).err();
    let not = Some(Error::Invalid("that is not a Matroska file"));
    assert_eq!(error(b""), not);
    assert_eq!(error(&[0; 100]), Some(Error::Invalid("an element of Matroska")));
    assert_eq!(error(&element(&[0x1a, 0x45, 0xdf, 0xa3], &element(&[0x42, 0x82], b"other"))), not);

    let mut random = 0x1234_5678u32;
    let mut next = move || {
        random ^= random << 13;
        random ^= random >> 17;
        random ^= random << 5;
        random as usize
    };
    for round in 0..1500 {
        let mut data = file(["index.mka", "pipe.mka", "aac_mkvmerge.mka", "opus_mkvmerge.webm"][round % 4]);
        let start = if next() % 2 == 0 { 700 } else { data.len() };
        for _ in 0..1 + next() % 12 {
            let at = 40 + next() % (start - 40);
            data[at] = [next() as u8, 0, 0xff, data[at] ^ 1 << (next() % 8)][next() % 4];
        }
        data.truncate(if next() % 5 == 0 { next() % data.len() } else { data.len() });
        if let Ok(mut reader) = Reader::open(Cursor::new(&data[..])) {
            for _ in 0..2 {
                let (packets, errors) = rest(&mut reader);
                assert!(packets.len() < 20_000 && errors < 20_000);
                for _ in 0..3 {
                    let _ = reader.seek(1, next() as i64 % 60_000 - 100);
                }
                let _ = reader.without_packets();
            }
        }
    }
}
