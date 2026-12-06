//! HLS playlists as the relay hands them on: every address in them made to
//! point back at the relay, and a master playlist written for the pictures
//! a device may choose from and the one sound that goes with them.

/// Tags whose `URI` attribute names another resource (RFC 8216 and its
/// low-latency additions). A line that is not a tag is an address as well.
const TAGS_WITH_URI: [&str; 9] = [
    "#EXT-X-MEDIA:",
    "#EXT-X-MAP:",
    "#EXT-X-KEY:",
    "#EXT-X-SESSION-KEY:",
    "#EXT-X-I-FRAME-STREAM-INF:",
    "#EXT-X-PART:",
    "#EXT-X-PRELOAD-HINT:",
    "#EXT-X-RENDITION-REPORT:",
    "#EXT-X-SESSION-DATA:",
];

/// Whether a response body is a playlist rather than media.
pub fn is_playlist(body: &[u8]) -> bool {
    let body = body.strip_prefix("\u{feff}".as_bytes()).unwrap_or(body);
    body.starts_with(b"#EXTM3U")
}

/// The playlist with every address resolved against `base`, the playlist's
/// own address, and passed through `relay`, which returns what the relay
/// serves it under.
pub fn rewrite(playlist: &str, base: &str, mut relay: impl FnMut(String) -> String) -> String {
    let mut out = String::with_capacity(playlist.len());
    for line in playlist.lines() {
        let line = line.trim_end_matches('\r');
        let trimmed = line.trim();
        if trimmed.is_empty() {
            out.push('\n');
            continue;
        }
        if !trimmed.starts_with('#') {
            out.push_str(&relay(absolute(base, trimmed)));
        } else if TAGS_WITH_URI.iter().any(|tag| trimmed.starts_with(tag)) {
            out.push_str(&replace_uri(trimmed, |uri| relay(absolute(base, uri))));
        } else {
            out.push_str(line);
        }
        out.push('\n');
    }
    out
}

/// A variant of a master playlist: a picture at one size, frame rate and
/// codec.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Variant {
    /// Its `#EXT-X-STREAM-INF` attribute list, as the master playlist has it
    /// (`BANDWIDTH`, `CODECS`, `RESOLUTION` …).
    pub attributes: String,
    /// Its media playlist.
    pub url: String,
}

/// A master playlist with `variants`, in their order, and when the sound
/// comes apart from the picture, one audio rendition, `audio`, for all of
/// them.
///
/// Each variant keeps the codecs, size, frame rate and bandwidth it had in
/// the original master playlist, which a device's player goes by to leave
/// out what it cannot play. Its audio, subtitle and caption groups are
/// replaced, because only one rendition of sound and none of text comes
/// along.
pub fn master(variants: &[Variant], audio: Option<&str>) -> String {
    let mut out = String::from("#EXTM3U\n#EXT-X-INDEPENDENT-SEGMENTS\n");
    if let Some(audio) = audio {
        out.push_str(&format!(
            "#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"audio\",NAME=\"Default\",DEFAULT=YES,AUTOSELECT=YES,URI=\"{audio}\"\n"
        ));
    }
    for variant in variants {
        let mut attributes: Vec<String> = attribute_list(&variant.attributes)
            .into_iter()
            .filter(|(key, _)| !matches!(*key, "AUDIO" | "SUBTITLES" | "CLOSED-CAPTIONS") && !key.starts_with("YT-"))
            .map(|(key, value)| format!("{key}={value}"))
            .collect();
        if audio.is_some() {
            attributes.push("AUDIO=\"audio\"".to_owned());
        }
        if !attributes.iter().any(|attribute| attribute.starts_with("BANDWIDTH=")) {
            // The one attribute a variant must have. Any figure will do for
            // a variant nothing was known of.
            attributes.insert(0, "BANDWIDTH=5000000".to_owned());
        }
        out.push_str(&format!("#EXT-X-STREAM-INF:{}\n{}\n", attributes.join(","), variant.url));
    }
    out
}

/// The attributes of a tag's attribute list, keys and raw values, quotes
/// kept. Values can contain commas inside their quotes.
fn attribute_list(list: &str) -> Vec<(&str, &str)> {
    let list = list
        .strip_prefix("#EXT-X-STREAM-INF:")
        .unwrap_or(list);
    let mut attributes = Vec::new();
    let mut rest = list;
    while !rest.is_empty() {
        let Some(equals) = rest.find('=') else { break };
        let key = rest[..equals].trim();
        let after = &rest[equals + 1..];
        let end = match after.strip_prefix('"') {
            Some(quoted) => quoted.find('"').map(|close| close + 2).unwrap_or(after.len()),
            None => after.find(',').unwrap_or(after.len()),
        };
        attributes.push((key, &after[..end]));
        rest = after[end..].trim_start_matches(',');
    }
    attributes
}

/// The tag with the value of its `URI` attribute passed through `relay`.
fn replace_uri(tag: &str, relay: impl FnOnce(&str) -> String) -> String {
    let needle = "URI=\"";
    let Some(start) = tag.find(needle).map(|index| index + needle.len()) else {
        return tag.to_owned();
    };
    let Some(length) = tag[start..].find('"') else {
        return tag.to_owned();
    };
    let end = start + length;
    format!("{}{}{}", &tag[..start], relay(&tag[start..end]), &tag[end..])
}

/// An address in a playlist, made absolute against the playlist's own.
fn absolute(base: &str, uri: &str) -> String {
    if uri.starts_with("http://") || uri.starts_with("https://") {
        return uri.to_owned();
    }
    let Some(scheme_end) = base.find("://") else {
        return uri.to_owned();
    };
    let authority = scheme_end + 3;
    let path_start = base[authority..]
        .find('/')
        .map(|index| authority + index)
        .unwrap_or(base.len());
    if let Some(rest) = uri.strip_prefix("//") {
        return format!("{}//{rest}", &base[..scheme_end + 1]);
    }
    if uri.starts_with('/') {
        return format!("{}{uri}", &base[..path_start]);
    }
    let path_end = base[path_start..]
        .find(['?', '#'])
        .map(|index| path_start + index)
        .unwrap_or(base.len());
    let directory = base[..path_end]
        .rfind('/')
        .filter(|index| *index >= path_start)
        .map(|index| &base[..index])
        .unwrap_or(&base[..path_start]);
    format!("{directory}/{uri}")
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: &str = "https://manifest.googlevideo.com/api/manifest/hls_variant/abc/index.m3u8";

    fn numbered() -> impl FnMut(String) -> String {
        let mut seen = Vec::new();
        move |url: String| {
            seen.push(url);
            format!("/t/{}", seen.len() - 1)
        }
    }

    #[test]
    fn segment_addresses_point_at_the_relay() {
        let playlist = "#EXTM3U\n#EXTINF:5.4,\nhttps://rr4.googlevideo.com/a/1\n#EXTINF:5.8,\nhttps://rr4.googlevideo.com/a/2\n#EXT-X-ENDLIST\n";

        let rewritten = rewrite(playlist, BASE, numbered());

        assert_eq!(rewritten, "#EXTM3U\n#EXTINF:5.4,\n/t/0\n#EXTINF:5.8,\n/t/1\n#EXT-X-ENDLIST\n");
    }

    #[test]
    fn a_tag_with_an_address_keeps_its_other_attributes() {
        let playlist = "#EXTM3U\n#EXT-X-MAP:URI=\"init.mp4\",BYTERANGE=\"720@0\"\n";

        let rewritten = rewrite(playlist, BASE, numbered());

        assert_eq!(rewritten, "#EXTM3U\n#EXT-X-MAP:URI=\"/t/0\",BYTERANGE=\"720@0\"\n");
    }

    #[test]
    fn a_relative_address_is_resolved_against_the_playlist() {
        let mut asked = Vec::new();

        rewrite("#EXTM3U\nseg/1.ts\n", BASE, |url| {
            asked.push(url);
            String::new()
        });

        assert_eq!(asked, ["https://manifest.googlevideo.com/api/manifest/hls_variant/abc/seg/1.ts"]);
    }

    #[test]
    fn a_root_relative_address_keeps_the_playlists_host() {
        assert_eq!(absolute(BASE, "/x/y.ts"), "https://manifest.googlevideo.com/x/y.ts");
    }

    #[test]
    fn a_query_in_the_playlist_address_is_not_part_of_its_directory() {
        assert_eq!(absolute("https://h.example/a/b.m3u8?x=1/2", "c.ts"), "https://h.example/a/c.ts");
    }

    #[test]
    fn a_scheme_relative_address_takes_the_playlists_scheme() {
        assert_eq!(absolute(BASE, "//other.example/z.ts"), "https://other.example/z.ts");
    }

    #[test]
    fn tags_without_addresses_and_blank_lines_pass_unchanged() {
        let playlist = "#EXTM3U\n#EXT-X-VERSION:3\n\n#EXT-X-TARGETDURATION:8\n";

        assert_eq!(rewrite(playlist, BASE, numbered()), playlist);
    }

    #[test]
    fn windows_line_endings_are_read_like_any_others() {
        let rewritten = rewrite("#EXTM3U\r\n#EXTINF:5,\r\nhttps://a.example/1\r\n", BASE, numbered());

        assert_eq!(rewritten, "#EXTM3U\n#EXTINF:5,\n/t/0\n");
    }

    fn variant(attributes: &str, url: &str) -> Variant {
        Variant { attributes: attributes.to_owned(), url: url.to_owned() }
    }

    #[test]
    fn the_master_keeps_the_variants_picture_and_pairs_it_with_one_sound() {
        let stream_inf = "#EXT-X-STREAM-INF:BANDWIDTH=4420000,CODECS=\"avc1.640028,mp4a.40.2\",RESOLUTION=1920x1080,FRAME-RATE=30,VIDEO-RANGE=SDR,YT-EXT-ABSOLUTE-LOUDNESS=-23.670,AUDIO=\"234\",SUBTITLES=\"vtt\",CLOSED-CAPTIONS=NONE";

        let master = master(&[variant(stream_inf, "https://v.example/v.m3u8")], Some("https://v.example/a.m3u8"));

        assert_eq!(
            master,
            "#EXTM3U\n#EXT-X-INDEPENDENT-SEGMENTS\n\
             #EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"audio\",NAME=\"Default\",DEFAULT=YES,AUTOSELECT=YES,URI=\"https://v.example/a.m3u8\"\n\
             #EXT-X-STREAM-INF:BANDWIDTH=4420000,CODECS=\"avc1.640028,mp4a.40.2\",RESOLUTION=1920x1080,FRAME-RATE=30,VIDEO-RANGE=SDR,AUDIO=\"audio\"\n\
             https://v.example/v.m3u8\n"
        );
    }

    #[test]
    fn the_master_offers_every_variant_in_order_with_the_one_sound() {
        let variants = [
            variant("BANDWIDTH=6321284,CODECS=\"avc1.64002A,mp4a.40.2\",RESOLUTION=1920x1080,FRAME-RATE=60,AUDIO=\"234\"", "1080p60.m3u8"),
            variant("BANDWIDTH=4688074,CODECS=\"avc1.640028,mp4a.40.2\",RESOLUTION=1920x1080,FRAME-RATE=30,AUDIO=\"234\"", "1080p30.m3u8"),
        ];

        let master = master(&variants, Some("a.m3u8"));

        assert_eq!(
            master,
            "#EXTM3U\n#EXT-X-INDEPENDENT-SEGMENTS\n\
             #EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"audio\",NAME=\"Default\",DEFAULT=YES,AUTOSELECT=YES,URI=\"a.m3u8\"\n\
             #EXT-X-STREAM-INF:BANDWIDTH=6321284,CODECS=\"avc1.64002A,mp4a.40.2\",RESOLUTION=1920x1080,FRAME-RATE=60,AUDIO=\"audio\"\n\
             1080p60.m3u8\n\
             #EXT-X-STREAM-INF:BANDWIDTH=4688074,CODECS=\"avc1.640028,mp4a.40.2\",RESOLUTION=1920x1080,FRAME-RATE=30,AUDIO=\"audio\"\n\
             1080p30.m3u8\n"
        );
    }

    #[test]
    fn a_master_for_a_variant_with_its_own_sound_has_no_audio_rendition() {
        let master = master(&[variant("BANDWIDTH=1000,CODECS=\"avc1.4d401f,mp4a.40.2\"", "v.m3u8")], None);

        assert_eq!(
            master,
            "#EXTM3U\n#EXT-X-INDEPENDENT-SEGMENTS\n#EXT-X-STREAM-INF:BANDWIDTH=1000,CODECS=\"avc1.4d401f,mp4a.40.2\"\nv.m3u8\n"
        );
    }

    #[test]
    fn a_variant_without_a_bandwidth_is_given_one() {
        let master = master(&[variant("RESOLUTION=1280x720", "v.m3u8")], None);

        assert!(master.contains("#EXT-X-STREAM-INF:BANDWIDTH=5000000,RESOLUTION=1280x720\n"), "{master}");
    }

    #[test]
    fn a_body_that_starts_with_the_playlist_tag_is_a_playlist() {
        assert!(is_playlist(b"#EXTM3U\n#EXT-X-VERSION:3\n"));
    }

    #[test]
    fn a_playlist_may_start_with_a_byte_order_mark() {
        assert!(is_playlist("\u{feff}#EXTM3U\n".as_bytes()));
    }

    #[test]
    fn a_transport_stream_is_not_a_playlist() {
        assert!(!is_playlist(&[0x47, 0x40, 0x00, 0x30]));
    }
}
