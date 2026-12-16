use std::path::Path;
use std::sync::OnceLock;

use regex::Regex;
use unicode_normalization::UnicodeNormalization;

use crate::models::MediaInfo;

const VIDEO_EXTS: &[&str] = &[
    "mkv", "mp4", "avi", "m4v", "mov", "wmv", "ts", "m2ts", "webm", "flv", "mpg", "mpeg", "vob",
    "iso", "ogm",
];
const SUBTITLE_EXTS: &[&str] = &["srt", "ass", "ssa", "sub", "idx", "vtt", "sup"];
const AUDIO_EXTS: &[&str] = &["mp3", "flac", "aac", "ogg", "opus", "wav", "m4a", "wma", "alac"];
const IMAGE_EXTS: &[&str] = &["jpg", "jpeg", "png", "webp", "gif", "bmp", "tiff", "svg", "heic"];
const DOCUMENT_EXTS: &[&str] = &[
    "pdf", "txt", "md", "doc", "docx", "xls", "xlsx", "csv", "json", "nfo", "epub",
];
const ARCHIVE_EXTS: &[&str] = &["zip", "rar", "7z", "tar", "gz", "bz2", "xz", "zst"];

const GENERIC_TV_DIRS: &[&str] = &[
    "tv",
    "tv shows",
    "tv_shows",
    "tv-shows",
    "shows",
    "series",
    "television",
    "anime",
    "specials",
    "extras",
    "featurettes",
    "season",
    "movies",
    "films",
    "cinema",
    "videos",
    "media",
];

pub fn is_subtitle_ext(ext: &str) -> bool {
    let e = ext.trim_start_matches('.').to_lowercase();
    SUBTITLE_EXTS.contains(&e.as_str())
}

pub fn classify_category(ext: &str) -> &'static str {
    let e = ext.trim_start_matches('.').to_lowercase();
    let s = e.as_str();
    if VIDEO_EXTS.contains(&s) {
        "video"
    } else if SUBTITLE_EXTS.contains(&s) {
        "subtitle"
    } else if AUDIO_EXTS.contains(&s) {
        "audio"
    } else if IMAGE_EXTS.contains(&s) {
        "image"
    } else if DOCUMENT_EXTS.contains(&s) {
        "document"
    } else if ARCHIVE_EXTS.contains(&s) {
        "archive"
    } else {
        "other"
    }
}

struct CompiledRegexes {
    season_dir: Regex,
    tv_sxxexx: Regex,
    tv_axb: Regex,
    tv_long: Regex,
    tv_ep_only: Regex,
    quality_cut: Regex,
    year: Regex,
    trailing_year: Regex,
    empty_brackets: Regex,
    multi_space: Regex,
    res: Vec<(Regex, &'static str)>,
    codec: Vec<(Regex, &'static str)>,
    source: Vec<(Regex, &'static str)>,
}

fn regexes() -> &'static CompiledRegexes {
    static RE: OnceLock<CompiledRegexes> = OnceLock::new();
    RE.get_or_init(|| CompiledRegexes {
        season_dir: Regex::new(r"(?i)^(?:season[\s._-]*(\d{1,2})|s(\d{1,2})|series[\s._-]*(\d{1,2}))$").unwrap(),
        tv_sxxexx: Regex::new(r"(?i)(?:^|[\s._\-\(\[])s(\d{1,2})[\s._-]*e(\d{1,3})(?:[-e]+(\d{1,3}))?(?:$|[\s._\-\)\]])").unwrap(),
        tv_axb: Regex::new(r"(?i)(?:^|[\s._\-\(\[])(\d{1,2})x(\d{1,3})(?:[-x](\d{1,3}))?(?:$|[\s._\-\)\]])").unwrap(),
        tv_long: Regex::new(r"(?i)season[\s._-]+(\d{1,2})[\s._-]+episode[\s._-]+(\d{1,3})").unwrap(),
        tv_ep_only: Regex::new(r"^(?:[Ee](?:pisode)?[\s._-]*)?(\d{1,3})(?:$|[\s._\-])").unwrap(),
        quality_cut: Regex::new(
            r"(?i)\b(?:2160p|1080[pi]|720p|576p|480p|4k|uhd|hdr10?\+?|dv|dolby[\s._-]*vision|blu-?ray|bdrip|brrip|web-?dl|webrip|hdtv|dvdrip|remux|x264|x265|h\.?264|h\.?265|hevc|avc|av1|xvid|vp9|aac|ac3|eac3|dts(?:-hd)?|truehd|atmos|flac|10bit|8bit|proper|repack|extended|unrated|directors?[\s._-]*cut)\b",
        ).unwrap(),
        year: Regex::new(r"(?:^|[\s._\-\(\[])((?:19[2-9]\d|20[0-3]\d))(?:$|[\s._\-\)\]])").unwrap(),
        trailing_year: Regex::new(r"[\s(\[]*(?:19[2-9]\d|20[0-3]\d)[\s)\]]*$").unwrap(),
        empty_brackets: Regex::new(r"[\(\[\{]\s*[\)\]\}]").unwrap(),
        multi_space: Regex::new(r"\s{2,}").unwrap(),
        res: vec![
            (Regex::new(r"(?i)\b(?:2160p|4k|uhd)\b").unwrap(), "2160p"),
            (Regex::new(r"(?i)\b1080[pi]\b").unwrap(), "1080p"),
            (Regex::new(r"(?i)\b720p\b").unwrap(), "720p"),
            (Regex::new(r"(?i)\b576p\b").unwrap(), "576p"),
            (Regex::new(r"(?i)\b480p\b").unwrap(), "480p"),
        ],
        codec: vec![
            (Regex::new(r"(?i)\bav1\b").unwrap(), "AV1"),
            (Regex::new(r"(?i)\b(?:x265|h\.?265|hevc)\b").unwrap(), "x265"),
            (Regex::new(r"(?i)\b(?:x264|h\.?264|avc)\b").unwrap(), "x264"),
            (Regex::new(r"(?i)\bxvid\b").unwrap(), "XviD"),
            (Regex::new(r"(?i)\bvp9\b").unwrap(), "VP9"),
        ],
        source: vec![
            (Regex::new(r"(?i)\bremux\b").unwrap(), "REMUX"),
            (Regex::new(r"(?i)\b(?:blu-?ray|bdrip|brrip)\b").unwrap(), "BluRay"),
            (Regex::new(r"(?i)\bweb-?dl\b").unwrap(), "WEB-DL"),
            (Regex::new(r"(?i)\bwebrip\b").unwrap(), "WEBRip"),
            (Regex::new(r"(?i)\bhdtv\b").unwrap(), "HDTV"),
            (Regex::new(r"(?i)\bdvdrip\b").unwrap(), "DVDRip"),
        ],
    })
}

pub fn extract_quality(text: &str) -> (Option<String>, Option<String>, Option<String>) {
    let norm = text.replace(['.', '_'], " ");
    let re = regexes();
    let res = re
        .res
        .iter()
        .find(|(p, _)| p.is_match(&norm))
        .map(|(_, l)| (*l).to_string());
    let codec = re
        .codec
        .iter()
        .find(|(p, _)| p.is_match(&norm))
        .map(|(_, l)| (*l).to_string());
    let source = re
        .source
        .iter()
        .find(|(p, _)| p.is_match(&norm))
        .map(|(_, l)| (*l).to_string());
    (res, codec, source)
}

fn clean_display_title(raw: &str) -> String {
    let re = regexes();
    let replaced = raw.replace(['.', '_'], " ");
    let no_brackets = re.empty_brackets.replace_all(&replaced, " ");
    let trimmed = no_brackets.trim_matches(|c: char| c.is_whitespace() || c == '-');
    re.multi_space.replace_all(trimmed, " ").trim().to_string()
}

pub fn normalize_title(raw: &str) -> String {
    let display = clean_display_title(raw);
    let mut no_diacritics = String::with_capacity(display.len());
    for ch in display.nfkd() {
        if !unicode_normalization::char::is_combining_mark(ch) {
            no_diacritics.push(ch);
        }
    }
    let replaced_amp = no_diacritics.replace('&', " and ");
    let mut clean = String::with_capacity(replaced_amp.len());
    for ch in replaced_amp.chars() {
        if ch == '\'' || ch == '’' || ch == '`' {
            continue;
        }
        if ch.is_ascii_alphanumeric() || ch.is_whitespace() {
            clean.push(ch.to_ascii_lowercase());
        } else {
            clean.push(' ');
        }
    }
    regexes().multi_space.replace_all(clean.trim(), " ").to_string()
}

fn strip_trailing_year(title: &str) -> String {
    regexes().trailing_year.replace(title, "").trim().to_string()
}

fn infer_show_from_parents(rel_parent_dir: &str) -> (Option<String>, Option<u32>) {
    if rel_parent_dir.is_empty() {
        return (None, None);
    }
    let re = regexes();
    let mut inferred_season: Option<u32> = None;
    for part in rel_parent_dir.split('/').rev() {
        let p = part.trim();
        if p.is_empty() || p == "." {
            continue;
        }
        if let Some(caps) = re.season_dir.captures(p) {
            if inferred_season.is_none() {
                for idx in [1, 2, 3] {
                    if let Some(m) = caps.get(idx) {
                        if let Ok(num) = m.as_str().parse::<u32>() {
                            inferred_season = Some(num);
                            break;
                        }
                    }
                }
            }
            continue;
        }
        let cleaned = clean_display_title(p);
        let lower = cleaned.to_lowercase();
        if cleaned.is_empty() || GENERIC_TV_DIRS.contains(&lower.as_str()) {
            continue;
        }
        return (Some(cleaned), inferred_season);
    }
    (None, inferred_season)
}

fn find_best_movie_year(text: &str) -> Option<(u32, usize)> {
    let re = regexes();
    let norm = text.replace(['.', '_'], " ");
    let search_limit = re
        .quality_cut
        .find(&norm)
        .map(|m| m.start())
        .unwrap_or(text.len());

    let mut before_quality: Vec<(u32, usize)> = Vec::new();
    let mut all_hits: Vec<(u32, usize)> = Vec::new();
    for caps in re.year.captures_iter(text) {
        if let Some(m) = caps.get(1) {
            if let Ok(yr) = m.as_str().parse::<u32>() {
                let idx = m.start();
                all_hits.push((yr, idx));
                if idx <= search_limit + 1 {
                    before_quality.push((yr, idx));
                }
            }
        }
    }
    before_quality
        .into_iter()
        .last()
        .or_else(|| all_hits.into_iter().last())
}

pub fn parse_media(filename: &str, rel_parent_dir: &str, category: &str) -> MediaInfo {
    if category != "video" && category != "subtitle" {
        return MediaInfo {
            media_type: "other".to_string(),
            ..Default::default()
        };
    }

    let stem = Path::new(filename)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(filename);
    let (resolution, codec, source) = extract_quality(&format!("{stem} {rel_parent_dir}"));
    let re = regexes();

    // 1. Check TV patterns first
    let mut season: Option<u32> = None;
    let mut episode: Option<u32> = None;
    let mut episode_end: Option<u32> = None;
    let mut raw_show_prefix = String::new();

    for pat in [&re.tv_sxxexx, &re.tv_axb, &re.tv_long] {
        if let Some(caps) = pat.captures(stem) {
            if let (Some(s_m), Some(e_m), Some(full_m)) = (caps.get(1), caps.get(2), caps.get(0)) {
                if let (Ok(s), Ok(e)) = (s_m.as_str().parse::<u32>(), e_m.as_str().parse::<u32>()) {
                    season = Some(s);
                    episode = Some(e);
                    if let Some(end_m) = caps.get(3) {
                        if let Ok(end_v) = end_m.as_str().parse::<u32>() {
                            if end_v > e {
                                episode_end = Some(end_v);
                            }
                        }
                    }
                    raw_show_prefix = stem[..full_m.start()].to_string();
                    break;
                }
            }
        }
    }

    // Episode-only filename inside explicit Season folder (e.g. "The Bear/Season 2/02 - Pasta.mkv")
    if season.is_none() {
        let (parent_show, parent_season) = infer_show_from_parents(rel_parent_dir);
        if parent_show.is_some() {
            if let Some(ps) = parent_season {
                if let Some(caps) = re.tv_ep_only.captures(stem.trim()) {
                    if let Some(m) = caps.get(1) {
                        if let Ok(ep_num) = m.as_str().parse::<u32>() {
                            if ep_num <= 250 {
                                season = Some(ps);
                                episode = Some(ep_num);
                                raw_show_prefix.clear();
                            }
                        }
                    }
                }
            }
        }
    }

    if let (Some(s), Some(e)) = (season, episode) {
        let mut show_title = clean_display_title(&raw_show_prefix);
        if !show_title.is_empty() {
            if let Some(q) = re.quality_cut.find(&show_title) {
                if q.start() > 0 {
                    show_title = show_title[..q.start()].trim_matches(|c: char| c == ' ' || c == '-').to_string();
                }
            }
        }
        if normalize_title(&show_title).len() < 2 {
            if let (Some(parent_show), _) = infer_show_from_parents(rel_parent_dir) {
                show_title = parent_show;
            }
        }
        let stripped = strip_trailing_year(&show_title);
        let mut norm_show = normalize_title(&stripped);
        if norm_show.is_empty() {
            norm_show = normalize_title(&show_title);
        }

        let media_key = if category == "video" && !norm_show.is_empty() {
            let mut ep_part = format!("s{s:02}e{e:02}");
            if let Some(end) = episode_end {
                ep_part.push_str(&format!("-e{end:02}"));
            }
            Some(format!("tv:{norm_show}:{ep_part}"))
        } else {
            None
        };

        return MediaInfo {
            media_type: "tv".to_string(),
            media_key,
            media_title: if show_title.is_empty() { None } else { Some(show_title) },
            season: Some(s),
            episode: Some(e),
            episode_end,
            year: None,
            resolution,
            codec,
            source,
        };
    }

    // 2. Check Movie pattern (Title + Year)
    let mut title_raw = String::new();
    let mut year_val: Option<u32> = None;

    if let Some((yr, idx)) = find_best_movie_year(stem) {
        year_val = Some(yr);
        title_raw = clean_display_title(&stem[..idx]);
    } else if !rel_parent_dir.is_empty() {
        let immediate_parent = rel_parent_dir.rsplit('/').next().unwrap_or("");
        if !GENERIC_TV_DIRS.contains(&immediate_parent.to_lowercase().as_str()) {
            if let Some((yr, idx)) = find_best_movie_year(immediate_parent) {
                year_val = Some(yr);
                title_raw = clean_display_title(&immediate_parent[..idx]);
            }
        }
    }

    if let Some(yr) = year_val {
        if !title_raw.is_empty() {
            if let Some(q) = re.quality_cut.find(&title_raw) {
                if q.start() > 0 {
                    title_raw = title_raw[..q.start()].trim_matches(|c: char| c == ' ' || c == '-').to_string();
                }
            }
            let norm_movie = normalize_title(&title_raw);
            if !norm_movie.is_empty() {
                let media_key = if category == "video" {
                    Some(format!("movie:{norm_movie}:{yr}"))
                } else {
                    None
                };
                return MediaInfo {
                    media_type: "movie".to_string(),
                    media_key,
                    media_title: Some(title_raw),
                    season: None,
                    episode: None,
                    episode_end: None,
                    year: Some(yr),
                    resolution,
                    codec,
                    source,
                };
            }
        }
    }

    MediaInfo {
        media_type: "other".to_string(),
        resolution,
        codec,
        source,
        ..Default::default()
    }
}
