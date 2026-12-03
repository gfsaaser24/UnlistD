// SPDX-License-Identifier: AGPL-3.0-or-later
//! Subscriptions out of a Google Takeout export.
//!
//! The user hands over either the archive Google sent them or the one file in
//! it that matters, `subscriptions.csv`. Both are read in memory: nothing from
//! an archive is ever written to disk, so no entry name can choose a path.
//!
//! Google translates the folder, the file name and the header row into the
//! language of the account, so nothing here goes by a name. The columns are
//! always in the same order: channel id, channel address, channel title.

use crate::is_channel_id;
use std::collections::HashSet;
use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;

/// The largest subscriptions file that is read, loose or inside an archive. A
/// row is about 110 bytes, so this is room for some 38,000 channels, while an
/// archive entry that unpacks to gigabytes is turned away.
const MAX_CSV_BYTES: u64 = 4 * 1024 * 1024;

/// How many csv files of one archive are read while looking for the
/// subscriptions. A full export has one small csv per playlist, so the list
/// can sit behind hundreds of them.
const MAX_CSV_ENTRIES: usize = 2_000;

/// More channels than one account follows. Each one becomes a row in the
/// database and a request to YouTube when the feed is refreshed.
const MAX_CHANNELS: usize = 10_000;

/// YouTube keeps channel names well under this; longer is not a name.
const MAX_TITLE_CHARS: usize = 200;

/// The subscriptions in a Takeout archive or a `subscriptions.csv`, as
/// (channel id, title) in the order of the file, each channel once. What the
/// file is goes by its content, not by its name. The error is one line for
/// the user.
pub fn read_subscriptions(path: &Path) -> Result<Vec<(String, String)>, String> {
    let file = File::open(path).map_err(|error| format!("The file could not be opened: {error}"))?;
    read_from(BufReader::new(file))
}

fn read_from<R: Read + Seek>(mut source: R) -> Result<Vec<(String, String)>, String> {
    const UNREADABLE: &str = "The file could not be read.";
    let mut start = Vec::new();
    source.by_ref().take(4).read_to_end(&mut start).map_err(|_| UNREADABLE)?;
    // A zip starts with its first entry, or with its end record when it has
    // none.
    if start == b"PK\x03\x04" || start == b"PK\x05\x06" {
        return read_zip(source);
    }

    // The size is asked for first, so a file that cannot be the list is not
    // read at all.
    let size = source.seek(SeekFrom::End(0)).map_err(|_| UNREADABLE)?;
    if size > MAX_CSV_BYTES {
        return Err("This file is too large to be a subscriptions list.".into());
    }
    source.seek(SeekFrom::Start(0)).map_err(|_| UNREADABLE)?;
    let mut bytes = Vec::new();
    source.take(MAX_CSV_BYTES).read_to_end(&mut bytes).map_err(|_| UNREADABLE)?;
    let csv = parse_csv(&bytes).ok_or("This file is not a zip or a csv file.")?;
    if csv.channels.is_empty() {
        return Err("This file has no subscriptions in it.".into());
    }
    capped(csv.channels)
}

fn read_zip<R: Read + Seek>(source: R) -> Result<Vec<(String, String)>, String> {
    let mut archive = zip::ZipArchive::new(source).map_err(|_| "This zip file could not be read.")?;
    let mut read = 0;
    let mut too_large = false;
    let mut history = false;
    for index in 0..archive.len() {
        let Some(Ok(name)) = archive.name_for_index(index) else {
            continue;
        };
        let name = name.to_ascii_lowercase();
        if name.ends_with("watch-history.html") || name.ends_with("watch-history.json") {
            history = true;
        }
        if !name.ends_with(".csv") {
            continue;
        }
        if read == MAX_CSV_ENTRIES {
            break;
        }
        read += 1;
        let Ok(entry) = archive.by_index(index) else {
            continue;
        };
        // The size an entry declares is checked before any of it is unpacked,
        // and the read is bounded as well because the declaration can lie.
        if entry.size() > MAX_CSV_BYTES {
            too_large = true;
            continue;
        }
        let mut bytes = Vec::new();
        if entry.take(MAX_CSV_BYTES + 1).read_to_end(&mut bytes).is_err() {
            continue;
        }
        if bytes.len() as u64 > MAX_CSV_BYTES {
            too_large = true;
            continue;
        }
        if let Some(csv) = parse_csv(&bytes).filter(|csv| csv.is_subscriptions) {
            return capped(csv.channels);
        }
    }
    Err(if too_large {
        "A csv file in this zip is too large to be a subscriptions list."
    } else if history {
        "This zip has watch history but no subscriptions, and history import is not supported."
    } else {
        "No subscriptions file was found in this zip."
    }
    .into())
}

fn capped(channels: Vec<(String, String)>) -> Result<Vec<(String, String)>, String> {
    if channels.len() > MAX_CHANNELS {
        return Err("This file lists more than 10,000 channels.".into());
    }
    Ok(channels)
}

/// What one csv file holds.
struct Csv {
    /// (channel id, title) of every row that starts with a channel id.
    channels: Vec<(String, String)>,
    /// True when a row's second column is the address of its own channel.
    /// Other files of an export start their rows with a channel id as well,
    /// the user's own (`channel.csv`, `comments.csv`), and this is what tells
    /// the subscriptions list from them. The address is `http://` in some
    /// exports and `https://` in others, so only its end is looked at.
    is_subscriptions: bool,
}

/// None when the bytes are not text.
fn parse_csv(bytes: &[u8]) -> Option<Csv> {
    let text = std::str::from_utf8(bytes).ok()?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut csv = Csv { channels: Vec::new(), is_subscriptions: false };
    let mut seen = HashSet::new();
    // The header needs no special case: its first column is not a channel id.
    for row in csv_rows(text) {
        let id = row[0].trim();
        if !is_channel_id(id) || !seen.insert(id.to_string()) {
            continue;
        }
        csv.is_subscriptions |= row.get(1).is_some_and(|address| address.trim().ends_with(id));
        let title = row.get(2).map(|title| title.trim()).unwrap_or_default();
        csv.channels.push((id.to_string(), title.chars().take(MAX_TITLE_CHARS).collect()));
    }
    Some(csv)
}

/// Splits csv text into rows of fields. Every row has at least one field. A
/// field in quotes can hold commas, line breaks and, written twice, quotes.
fn csv_rows(text: &str) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    let mut row = Vec::new();
    let mut field = String::new();
    let mut quoted = false;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if quoted {
            match c {
                '"' if chars.peek() == Some(&'"') => {
                    chars.next();
                    field.push('"');
                }
                '"' => quoted = false,
                _ => field.push(c),
            }
        } else {
            match c {
                '"' if field.is_empty() => quoted = true,
                ',' => row.push(std::mem::take(&mut field)),
                '\n' => {
                    row.push(std::mem::take(&mut field));
                    rows.push(std::mem::take(&mut row));
                }
                '\r' => {}
                _ => field.push(c),
            }
        }
    }
    if !field.is_empty() || !row.is_empty() {
        row.push(field);
        rows.push(row);
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Cursor, Write};
    use zip::write::SimpleFileOptions;

    /// A made-up, well-formed channel id.
    fn id(n: usize) -> String {
        format!("UC{n:022}")
    }

    fn zip_of(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (name, bytes) in entries {
            writer.start_file(*name, SimpleFileOptions::default()).unwrap();
            writer.write_all(bytes).unwrap();
        }
        writer.finish().unwrap().into_inner()
    }

    fn read(bytes: &[u8]) -> Result<Vec<(String, String)>, String> {
        read_from(Cursor::new(bytes))
    }

    fn pair(id: &str, title: &str) -> (String, String) {
        (id.to_string(), title.to_string())
    }

    /// Counts what is read from the file underneath.
    struct Counting {
        inner: Cursor<Vec<u8>>,
        read: usize,
    }

    impl Read for Counting {
        fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
            let count = self.inner.read(buffer)?;
            self.read += count;
            Ok(count)
        }
    }

    impl Seek for Counting {
        fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
            self.inner.seek(to)
        }
    }

    #[test]
    fn a_loose_csv_with_an_english_header_is_read_by_column() {
        let csv = "Channel Id,Channel Url,Channel Title\n\
                   UCaaaaaaaaaaaaaaaaaaaaaa,http://www.youtube.com/channel/UCaaaaaaaaaaaaaaaaaaaaaa,Plain Old Http\n\
                   UCbbbbbbbbbbbbbbbbbbbbbb,https://www.youtube.com/channel/UCbbbbbbbbbbbbbbbbbbbbbb,Newer Https\n";
        assert_eq!(
            read(csv.as_bytes()).unwrap(),
            [
                pair("UCaaaaaaaaaaaaaaaaaaaaaa", "Plain Old Http"),
                pair("UCbbbbbbbbbbbbbbbbbbbbbb", "Newer Https"),
            ]
        );
    }

    /// Windows line ends, as a file saved from a spreadsheet has them.
    #[test]
    fn line_ends_of_either_kind_end_a_row() {
        let csv = "Channel Id,Channel Url,Channel Title\r\n\
                   UCaaaaaaaaaaaaaaaaaaaaaa,http://www.youtube.com/channel/UCaaaaaaaaaaaaaaaaaaaaaa,First\r\n\
                   UCbbbbbbbbbbbbbbbbbbbbbb,http://www.youtube.com/channel/UCbbbbbbbbbbbbbbbbbbbbbb,Last without a line end";
        assert_eq!(
            read(csv.as_bytes()).unwrap(),
            [
                pair("UCaaaaaaaaaaaaaaaaaaaaaa", "First"),
                pair("UCbbbbbbbbbbbbbbbbbbbbbb", "Last without a line end"),
            ]
        );
    }

    /// The header is in the language of the account and the file may start
    /// with a byte-order mark, which would otherwise glue itself to the first
    /// field.
    #[test]
    fn a_byte_order_mark_and_a_german_header_change_nothing() {
        let csv = "\u{feff}Kanal-ID,Kanal-URL,Kanaltitel\n\
                   UCcccccccccccccccccccccc,http://www.youtube.com/channel/UCcccccccccccccccccccccc,Erster Kanal\n";
        assert_eq!(read(csv.as_bytes()).unwrap(), [pair("UCcccccccccccccccccccccc", "Erster Kanal")]);

        // With no header at all the mark sits in front of the first id.
        let bare = "\u{feff}UCcccccccccccccccccccccc,http://www.youtube.com/channel/UCcccccccccccccccccccccc,Erster Kanal\n";
        assert_eq!(read(bare.as_bytes()).unwrap(), [pair("UCcccccccccccccccccccccc", "Erster Kanal")]);
    }

    #[test]
    fn a_quoted_title_keeps_its_commas_and_quotes() {
        let csv = "Channel Id,Channel Url,Channel Title\n\
                   UCdddddddddddddddddddddd,http://www.youtube.com/channel/UCdddddddddddddddddddddd,\"Salt, Fat, Acid\"\n\
                   UCeeeeeeeeeeeeeeeeeeeeee,http://www.youtube.com/channel/UCeeeeeeeeeeeeeeeeeeeeee,\"The \"\"Real\"\" Deal, Daily\"\n";
        assert_eq!(
            read(csv.as_bytes()).unwrap(),
            [
                pair("UCdddddddddddddddddddddd", "Salt, Fat, Acid"),
                pair("UCeeeeeeeeeeeeeeeeeeeeee", "The \"Real\" Deal, Daily"),
            ]
        );
    }

    #[test]
    fn a_row_that_does_not_start_with_a_channel_id_is_skipped() {
        let csv = "Channel Id,Channel Url,Channel Title\n\
                   UCffffffffffffffffffffff,http://www.youtube.com/channel/UCffffffffffffffffffffff,Kept\n\
                   UC/../../../../../../etc,http://www.youtube.com/channel/UC/../../../../../../etc,Not An Id\n\
                   PLffffffffffffffffffffff,http://www.youtube.com/playlist?list=PLffffffffffffffffffffff,A Playlist\n\
                   ,,\n\
                   UCgggggggggggggggggggggg,http://www.youtube.com/channel/UCgggggggggggggggggggggg,Also Kept\n";
        assert_eq!(
            read(csv.as_bytes()).unwrap(),
            [pair("UCffffffffffffffffffffff", "Kept"), pair("UCgggggggggggggggggggggg", "Also Kept")]
        );
    }

    #[test]
    fn a_channel_listed_twice_is_returned_once() {
        let csv = "UChhhhhhhhhhhhhhhhhhhhhh,http://www.youtube.com/channel/UChhhhhhhhhhhhhhhhhhhhhh,First Mention\n\
                   UChhhhhhhhhhhhhhhhhhhhhh,http://www.youtube.com/channel/UChhhhhhhhhhhhhhhhhhhhhh,Second Mention\n";
        assert_eq!(read(csv.as_bytes()).unwrap(), [pair("UChhhhhhhhhhhhhhhhhhhhhh", "First Mention")]);
    }

    #[test]
    fn a_title_longer_than_any_channel_name_is_cut() {
        let csv = format!("{0},http://www.youtube.com/channel/{0},{1}\n", id(1), "ä".repeat(500));
        let channels = read(csv.as_bytes()).unwrap();
        assert_eq!(channels[0].1, "ä".repeat(200));
    }

    #[test]
    fn a_file_listing_more_channels_than_anyone_follows_is_refused() {
        let rows = |count: usize| -> String {
            (0..count).map(|n| format!("{0},http://www.youtube.com/channel/{0},Channel {n}\n", id(n))).collect()
        };
        assert_eq!(read(rows(10_000).as_bytes()).unwrap().len(), 10_000);
        assert_eq!(read(rows(10_001).as_bytes()).unwrap_err(), "This file lists more than 10,000 channels.");
    }

    /// Covers AE2's file: an export made in German, where the folder, the
    /// file and the header are all translated.
    #[test]
    fn a_german_archive_with_250_channels_is_read_in_full() {
        let mut csv = String::from("\u{feff}Kanal-ID,Kanal-URL,Kanaltitel\n");
        for n in 0..250 {
            csv.push_str(&format!("{0},http://www.youtube.com/channel/{0},\"Kanal {n}, der\"\n", id(n)));
        }
        let archive = zip_of(&[
            ("Takeout/archive_browser.html", b"<html></html>"),
            ("Takeout/YouTube und YouTube Music/Abos/Abos.csv", csv.as_bytes()),
        ]);
        let channels = read(&archive).unwrap();
        assert_eq!(channels.len(), 250);
        assert_eq!(channels[0], pair("UC0000000000000000000000", "Kanal 0, der"));
        assert_eq!(channels[249], pair("UC0000000000000000000249", "Kanal 249, der"));
    }

    /// A full export has other csv files, and several of them start every row
    /// with a channel id too: the user's own. Only the subscriptions list
    /// follows the id with the address of that same channel.
    #[test]
    fn the_subscriptions_file_is_found_among_other_csv_files() {
        let own = "UCmmmmmmmmmmmmmmmmmmmmmm";
        let channel = format!("Channel ID,Channel Title (Original),Channel Visibility\n{own},My Own Channel,Public\n");
        let comments = format!(
            "Channel ID,Comment Create Timestamp,Price,Comment ID,Parent Comment ID,Video ID,Comment Text\n\
             {own},2024-06-01T10:00:00+00:00,0,Ugabcdefghijklmnop,,abcdefghijk,\"{{\"\"text\"\":\"\"Nice, thanks\"\"}}\"\n"
        );
        let playlist = "Video ID,Playlist Video Creation Timestamp\nabcdefghijk,2024-06-01T10:00:00+00:00\n";
        let subscriptions = "Channel Id,Channel Url,Channel Title\n\
                             UCnnnnnnnnnnnnnnnnnnnnnn,http://www.youtube.com/channel/UCnnnnnnnnnnnnnnnnnnnnnn,Followed One\n\
                             UCoooooooooooooooooooooo,http://www.youtube.com/channel/UCoooooooooooooooooooooo,Followed Two\n";
        let archive = zip_of(&[
            ("Takeout/YouTube and YouTube Music/channels/channel.csv", channel.as_bytes()),
            ("Takeout/YouTube and YouTube Music/comments/comments.csv", comments.as_bytes()),
            ("Takeout/YouTube and YouTube Music/playlists/Watch later-videos.csv", playlist.as_bytes()),
            ("Takeout/YouTube and YouTube Music/subscriptions/subscriptions.csv", subscriptions.as_bytes()),
        ]);
        assert_eq!(
            read(&archive).unwrap(),
            [pair("UCnnnnnnnnnnnnnnnnnnnnnn", "Followed One"), pair("UCoooooooooooooooooooooo", "Followed Two")]
        );
    }

    #[test]
    fn an_archive_without_a_subscriptions_file_says_so() {
        let own = "UCmmmmmmmmmmmmmmmmmmmmmm";
        let channel = format!("Channel ID,Channel Title (Original),Channel Visibility\n{own},My Own Channel,Public\n");
        let archive = zip_of(&[
            ("Takeout/archive_browser.html", b"<html></html>"),
            ("Takeout/YouTube and YouTube Music/channels/channel.csv", channel.as_bytes()),
        ]);
        assert_eq!(read(&archive).unwrap_err(), "No subscriptions file was found in this zip.");
        assert_eq!(read(&zip_of(&[])).unwrap_err(), "No subscriptions file was found in this zip.");
    }

    #[test]
    fn a_csv_with_nothing_but_its_header_says_so() {
        let header = "Channel Id,Channel Url,Channel Title\n";
        assert_eq!(read(header.as_bytes()).unwrap_err(), "This file has no subscriptions in it.");
        assert_eq!(read(b"").unwrap_err(), "This file has no subscriptions in it.");
    }

    #[test]
    fn a_file_that_is_neither_a_zip_nor_text_says_so() {
        let png = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 0x0d, b'I', b'H', b'D', b'R'];
        assert_eq!(read(&png).unwrap_err(), "This file is not a zip or a csv file.");
        // Takeout's other archive format, which starts with the gzip mark.
        let tgz = [0x1f, 0x8b, 0x08, 0, 0, 0, 0, 0, 0, 0x03];
        assert_eq!(read(&tgz).unwrap_err(), "This file is not a zip or a csv file.");
    }

    #[test]
    fn a_zip_that_is_cut_short_says_so() {
        let csv = format!("{0},http://www.youtube.com/channel/{0},Channel\n", id(1));
        let archive = zip_of(&[("Takeout/subscriptions.csv", csv.as_bytes())]);
        assert_eq!(read(&archive[..archive.len() / 2]).unwrap_err(), "This zip file could not be read.");
    }

    #[test]
    fn an_archive_of_watch_history_alone_says_history_is_not_imported() {
        let message = "This zip has watch history but no subscriptions, and history import is not supported.";
        let html = zip_of(&[("Takeout/YouTube and YouTube Music/history/watch-history.html", b"<html></html>")]);
        assert_eq!(read(&html).unwrap_err(), message);
        let json = zip_of(&[("Takeout/YouTube and YouTube Music/history/watch-history.json", b"[]")]);
        assert_eq!(read(&json).unwrap_err(), message);

        // History next to subscriptions is no obstacle.
        let csv = format!("{0},http://www.youtube.com/channel/{0},Channel\n", id(1));
        let both = zip_of(&[
            ("Takeout/YouTube and YouTube Music/history/watch-history.html", b"<html></html>"),
            ("Takeout/YouTube and YouTube Music/subscriptions/subscriptions.csv", csv.as_bytes()),
        ]);
        assert_eq!(read(&both).unwrap(), [(id(1), "Channel".to_string())]);
    }

    /// The entry is stored without compression, so reading it would pull
    /// every one of its bytes out of the file underneath.
    #[test]
    fn an_archive_entry_over_the_size_cap_is_refused_unread() {
        let row = format!("{0},http://www.youtube.com/channel/{0},Channel\n", id(1));
        let mut big = row.clone().into_bytes();
        big.resize(4 * 1024 * 1024 + 1, b'\n');

        let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let stored = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        writer.start_file("Takeout/subscriptions.csv", stored).unwrap();
        writer.write_all(&big).unwrap();
        let archive = writer.finish().unwrap().into_inner();

        let mut source = Counting { inner: Cursor::new(archive), read: 0 };
        assert_eq!(
            read_from(&mut source).unwrap_err(),
            "A csv file in this zip is too large to be a subscriptions list."
        );
        assert!(source.read < 64 * 1024, "{} bytes read", source.read);

        // One byte less and it is read.
        big.pop();
        assert_eq!(read(&zip_of(&[("Takeout/subscriptions.csv", &big)])).unwrap(), [(id(1), "Channel".to_string())]);
    }

    /// A full export has a csv per playlist, so the subscriptions are looked
    /// for behind many others, but not behind any number of them.
    #[test]
    fn the_search_through_an_archive_ends_after_2000_csv_files() {
        let playlist = b"Video ID,Playlist Video Creation Timestamp\nabcdefghijk,2024-06-01T10:00:00+00:00\n";
        let subscriptions = format!("{0},http://www.youtube.com/channel/{0},Channel\n", id(1));
        let archive_with = |playlists: usize| {
            let names: Vec<String> = (0..playlists).map(|n| format!("Takeout/playlists/List {n}-videos.csv")).collect();
            let mut entries: Vec<(&str, &[u8])> = names.iter().map(|name| (name.as_str(), &playlist[..])).collect();
            entries.push(("Takeout/subscriptions/subscriptions.csv", subscriptions.as_bytes()));
            zip_of(&entries)
        };
        assert_eq!(read(&archive_with(1_999)).unwrap(), [(id(1), "Channel".to_string())]);
        assert_eq!(read(&archive_with(2_000)).unwrap_err(), "No subscriptions file was found in this zip.");
    }

    #[test]
    fn a_loose_file_over_the_size_cap_is_refused_unread() {
        let mut big = format!("{0},http://www.youtube.com/channel/{0},Channel\n", id(1)).into_bytes();
        big.resize(4 * 1024 * 1024 + 1, b'\n');
        let mut source = Counting { inner: Cursor::new(big), read: 0 };
        assert_eq!(read_from(&mut source).unwrap_err(), "This file is too large to be a subscriptions list.");
        assert!(source.read < 64 * 1024, "{} bytes read", source.read);
    }

    /// The name says csv, the content is a zip: the content decides.
    #[test]
    fn a_file_is_read_as_what_its_content_is() {
        let csv = format!("{0},http://www.youtube.com/channel/{0},From A File\n", id(7));
        let archive = zip_of(&[("Takeout/YouTube and YouTube Music/subscriptions/subscriptions.csv", csv.as_bytes())]);
        let path = std::env::temp_dir().join(format!("unlisted-takeout-test-{}.csv", std::process::id()));
        std::fs::write(&path, archive).unwrap();
        let channels = read_subscriptions(&path);
        std::fs::remove_file(&path).unwrap();
        assert_eq!(channels.unwrap(), [(id(7), "From A File".to_string())]);

        let missing = read_subscriptions(&path).unwrap_err();
        assert!(missing.starts_with("The file could not be opened"), "{missing}");
    }
}
