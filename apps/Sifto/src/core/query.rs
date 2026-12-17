//! High-throughput Everything-compatible query parser, SIMD `memchr` parallel scanner,
//! incremental narrowing cache, cancelable generation guard, and visible-row highlighter.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use regex::{Regex, RegexBuilder};

use crate::core::index::{Cursor, IndexEngine, VolumeStore, is_delta_id, make_delta_id};
use crate::core::model::{
    FileCategory, ScopeFilter, SortColumn, SortOrder, flags_category, flags_has_non_ascii,
    flags_is_dir, flags_is_hidden,
};
use crate::core::snapshot::VolumeSnapshot;
use crate::platform::pinyin::{find_pinyin_highlight_ranges, normalize_nfc};

const MAX_CACHED_HITS: usize = 50_000;
// Retain a short, ordered prefix beyond the requested range. A removal can
// then promote a known next hit without rescanning an entire volume.
const REFRESH_RESERVE: usize = 256;
pub const INITIAL_RESULTS: usize = 5_000;
/// Minimum nodes in a volume before fanning out across 4 scoped worker threads.
const PARALLEL_THRESHOLD: usize = 32_768;
const PARALLEL_SHARDS: usize = 4;

// ---------------------------------------------------------------------------
// Everything-Compatible Query AST
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub enum SizePredicate {
    Gt(u64),
    Ge(u64),
    Lt(u64),
    Le(u64),
    Range(u64, u64),
}

impl SizePredicate {
    #[inline]
    pub fn matches(&self, size: u64) -> bool {
        match *self {
            Self::Gt(v) => size > v,
            Self::Ge(v) => size >= v,
            Self::Lt(v) => size < v,
            Self::Le(v) => size <= v,
            Self::Range(lo, hi) => size >= lo && size <= hi,
        }
    }
}

#[derive(Debug, Clone)]
pub enum TimePredicate {
    Since(i64),
    Before(i64),
    Range(i64, i64),
}

impl TimePredicate {
    #[inline]
    pub fn matches(&self, mtime: i64) -> bool {
        match *self {
            Self::Since(s) => mtime >= s,
            Self::Before(b) => mtime > 0 && mtime < b,
            Self::Range(lo, hi) => mtime >= lo && mtime < hi,
        }
    }
}

#[derive(Debug, Clone, Eq, PartialEq)]
pub struct TextNeedle {
    /// Lowercased UTF-8 NFC needle.
    pub lower: String,
    pub is_ascii: bool,
    /// Rare-byte anchor index inside `lower` for SIMD `memchr::memchr2`.
    pub anchor_idx: usize,
    pub anchor_lo: u8,
    pub anchor_hi: u8,
    /// Eligible for Chinese Pinyin initials/full matching (ASCII alphabetic/alphanumeric).
    pub pinyin_eligible: bool,
}

fn byte_rarity_rank(b: u8) -> u8 {
    match b {
        b'0'..=b'9' => 9,
        b'_' | b'-' | b'.' | b' ' => 2,
        b'e' | b't' | b'a' | b'o' | b'i' | b'n' | b's' | b'r' | b'c' | b'm' => 1,
        b'j' | b'q' | b'x' | b'z' | b'k' | b'v' | b'w' | b'y' => 8,
        b'a'..=b'z' => 5,
        _ => 7,
    }
}

impl TextNeedle {
    pub fn new(raw: &str) -> Self {
        let norm = normalize_nfc(raw);
        let lower = norm.to_lowercase();
        let is_ascii = lower.is_ascii();
        let (anchor_idx, anchor_lo) = if is_ascii && !lower.is_empty() {
            let mut best_i = 0usize;
            let mut best_rank = 0u8;
            for (i, &b) in lower.as_bytes().iter().enumerate() {
                let r = byte_rarity_rank(b);
                if r >= best_rank {
                    best_rank = r;
                    best_i = i;
                }
            }
            (best_i, lower.as_bytes()[best_i])
        } else {
            (0, lower.as_bytes().first().copied().unwrap_or(0))
        };
        let anchor_hi = anchor_lo.to_ascii_uppercase();
        let pinyin_eligible =
            is_ascii && !lower.is_empty() && lower.bytes().all(|b| b.is_ascii_alphanumeric());
        Self {
            lower,
            is_ascii,
            anchor_idx,
            anchor_lo,
            anchor_hi,
            pinyin_eligible,
        }
    }
}

#[derive(Debug, Clone)]
pub enum Clause {
    /// One or more OR alternatives (`a|b` or `a;b`).
    NameAny(Vec<TextNeedle>),
    /// Extension list (`ext:pdf;docx`), lowercased without leading dot.
    Exts(Vec<String>),
    /// Size predicate (`size:>10mb`, `size:<500kb`, `size:1m..10m`).
    Size(SizePredicate),
    /// Modified timestamp predicate (`dm:today`, `dm:7d`, `dm:2026`).
    Modified(TimePredicate),
    /// Path substring / prefix filter (`in:~/Downloads`, `path:财务`).
    PathContains(String),
    /// Directories only (`folder:` / `dir:`).
    FoldersOnly,
    /// Files only (`file:`).
    FilesOnly,
    /// Regex against filename (`/pattern/`).
    Regex(Regex),
}

#[derive(Debug, Clone)]
pub struct ParsedClause {
    pub negated: bool,
    pub clause: Clause,
}

#[derive(Debug, Clone)]
pub struct ParsedQuery {
    pub clauses: Vec<ParsedClause>,
    /// Positive text needles extracted for UI match highlighting on visible rows.
    pub highlight_terms: Vec<TextNeedle>,
    pub invalid: bool,
}

impl ParsedQuery {
    pub fn parse(raw: &str, now_secs: i64) -> Self {
        let mut clauses = Vec::new();
        let mut highlight_terms = Vec::new();
        let mut invalid = raw.chars().filter(|&c| c == '"').count() % 2 != 0;

        for raw_tok in split_query_tokens(raw) {
            if raw_tok.is_empty() {
                continue;
            }
            let (negated, tok) = match raw_tok.strip_prefix('!') {
                Some(rest) if !rest.is_empty() => (true, rest),
                _ => (false, raw_tok.as_str()),
            };

            let lower_tok = tok.to_ascii_lowercase();
            let parsed = if lower_tok == "folder:" || lower_tok == "dir:" {
                Some(Clause::FoldersOnly)
            } else if lower_tok == "file:" {
                Some(Clause::FilesOnly)
            } else if let Some(rest) = strip_prefix_ci(tok, "ext:") {
                let exts: Vec<String> = rest
                    .split([';', '|', ','])
                    .map(|s| s.trim().trim_start_matches('.').to_ascii_lowercase())
                    .filter(|s| !s.is_empty())
                    .collect();
                if exts.is_empty() {
                    None
                } else {
                    Some(Clause::Exts(exts))
                }
            } else if let Some(rest) = strip_prefix_ci(tok, "size:") {
                parse_size_predicate(rest).map(Clause::Size)
            } else if let Some(rest) = strip_prefix_ci(tok, "dm:") {
                parse_time_predicate(rest, now_secs).map(Clause::Modified)
            } else if let Some(rest) =
                strip_prefix_ci(tok, "in:").or_else(|| strip_prefix_ci(tok, "path:"))
            {
                let expanded = expand_tilde(rest);
                if expanded.is_empty() {
                    None
                } else {
                    Some(Clause::PathContains(
                        normalize_nfc(&expanded).to_lowercase(),
                    ))
                }
            } else if tok.len() >= 3 && tok.starts_with('/') && tok.ends_with('/') {
                let pat = &tok[1..tok.len() - 1];
                let case_sensitive = pat.chars().any(|c| c.is_uppercase());
                RegexBuilder::new(pat)
                    .case_insensitive(!case_sensitive)
                    .size_limit(1 << 20)
                    .build()
                    .ok()
                    .map(Clause::Regex)
            } else {
                let alts: Vec<TextNeedle> = tok
                    .split(['|', ';'])
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(TextNeedle::new)
                    .collect();
                if alts.is_empty() {
                    None
                } else {
                    if !negated {
                        highlight_terms.extend(alts.iter().cloned());
                    }
                    Some(Clause::NameAny(alts))
                }
            };

            if let Some(clause) = parsed {
                clauses.push(ParsedClause { negated, clause });
            } else {
                invalid = true;
            }
        }

        // Sort clauses by selectivity cost: O(1) bitflags & interned ext_id FIRST, then hot
        // filename SIMD match, then cold metadata (`size:` / `dm:`), then regex & path rebuild.
        clauses.sort_by_key(|pc| match &pc.clause {
            Clause::FoldersOnly | Clause::FilesOnly => 0u8,
            Clause::Exts(_) => 1,
            Clause::NameAny(_) => 2,
            Clause::Size(_) | Clause::Modified(_) => 3,
            Clause::Regex(_) => 4,
            Clause::PathContains(_) => 5,
        });

        Self {
            clauses,
            highlight_terms,
            invalid,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.clauses.is_empty()
    }
}

fn split_query_tokens(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    for ch in raw.chars() {
        match ch {
            '"' => in_quotes = !in_quotes,
            c if c.is_whitespace() && !in_quotes => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            c => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn strip_prefix_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    if s.as_bytes()
        .get(..prefix.len())?
        .eq_ignore_ascii_case(prefix.as_bytes())
    {
        Some(&s[prefix.len()..])
    } else {
        None
    }
}

fn expand_tilde(s: &str) -> String {
    if let Some(rest) = s.strip_prefix("~/")
        && let Some(home) = std::env::var_os("HOME")
    {
        return format!("{}/{}", home.to_string_lossy(), rest);
    }
    s.to_string()
}

pub fn parse_size_bytes(s: &str) -> Option<u64> {
    let trimmed = s.trim().to_ascii_lowercase();
    if trimmed.is_empty() {
        return None;
    }
    let split = trimmed
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .unwrap_or(trimmed.len());
    let num: f64 = trimmed[..split].parse().ok()?;
    let unit = trimmed[split..].trim();
    let mult: f64 = match unit {
        "" | "b" => 1.0,
        "kib" => 1024.0,
        "mib" => 1_048_576.0,
        "gib" => 1_073_741_824.0,
        "tib" => 1_099_511_627_776.0,
        "k" | "kb" => 1_000.0,
        "m" | "mb" => 1_000_000.0,
        "g" | "gb" => 1_000_000_000.0,
        "t" | "tb" => 1_000_000_000_000.0,
        _ => return None,
    };
    let bytes = num * mult;
    (bytes.is_finite() && bytes < u64::MAX as f64).then_some(bytes as u64)
}

fn parse_size_predicate(s: &str) -> Option<SizePredicate> {
    let s = s.trim();
    if let Some((a, b)) = s.split_once("..") {
        let lo = parse_size_bytes(a)?;
        let hi = parse_size_bytes(b)?;
        return Some(SizePredicate::Range(lo.min(hi), lo.max(hi)));
    }
    if let Some(rest) = s.strip_prefix(">=") {
        return parse_size_bytes(rest).map(SizePredicate::Ge);
    }
    if let Some(rest) = s.strip_prefix("<=") {
        return parse_size_bytes(rest).map(SizePredicate::Le);
    }
    if let Some(rest) = s.strip_prefix('>') {
        return parse_size_bytes(rest).map(SizePredicate::Gt);
    }
    if let Some(rest) = s.strip_prefix('<') {
        return parse_size_bytes(rest).map(SizePredicate::Lt);
    }
    parse_size_bytes(s).map(SizePredicate::Ge)
}

fn parse_time_predicate(s: &str, now_secs: i64) -> Option<TimePredicate> {
    let lower = s.trim().to_ascii_lowercase();
    match lower.as_str() {
        "today" | "yesterday" | "week" | "thisweek" | "month" | "thismonth" => {
            let mut tm: libc::tm = unsafe { std::mem::zeroed() };
            if unsafe { libc::localtime_r(&now_secs, &mut tm) }.is_null() {
                return None;
            }
            tm.tm_hour = 0;
            tm.tm_min = 0;
            tm.tm_sec = 0;
            let mut days = 1;
            let month = matches!(lower.as_str(), "month" | "thismonth");
            if month {
                tm.tm_mday = 1;
            } else if matches!(lower.as_str(), "week" | "thisweek") {
                tm.tm_mday -= (tm.tm_wday + 6) % 7;
                days = 7;
            } else if lower == "yesterday" {
                tm.tm_mday -= 1;
            }
            let start = local_time(&mut tm);
            if month {
                tm.tm_mon += 1;
            } else {
                tm.tm_mday += days;
            }
            Some(TimePredicate::Range(start, local_time(&mut tm)))
        }
        _ => {
            if let Some(days_str) = lower.strip_suffix('d')
                && let Ok(days) = days_str.parse::<i64>()
            {
                return Some(TimePredicate::Since(
                    now_secs.checked_sub(u32::try_from(days).ok()? as i64 * 86_400)?,
                ));
            }
            if let Some(hrs_str) = lower.strip_suffix('h')
                && let Ok(hrs) = hrs_str.parse::<i64>()
            {
                return Some(TimePredicate::Since(
                    now_secs.checked_sub(u32::try_from(hrs).ok()? as i64 * 3_600)?,
                ));
            }
            if lower.len() == 4
                && let Ok(year) = lower.parse::<i32>()
                && (1970..=2100).contains(&year)
            {
                let start = year_start_unix(year);
                let end = year_start_unix(year + 1);
                return Some(TimePredicate::Range(start, end));
            }
            if let Some(rest) = lower.strip_prefix('>') {
                return parse_ymd_unix(rest).map(TimePredicate::Since);
            }
            if let Some(rest) = lower.strip_prefix('<') {
                return parse_ymd_unix(rest).map(TimePredicate::Before);
            }
            let mut tm = date_parts(&lower)?;
            let start = local_time(&mut tm);
            tm.tm_mday += 1;
            Some(TimePredicate::Range(start, local_time(&mut tm)))
        }
    }
}

fn year_start_unix(year: i32) -> i64 {
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    tm.tm_year = year - 1900;
    tm.tm_mon = 0;
    tm.tm_mday = 1;
    local_time(&mut tm)
}

fn local_time(tm: &mut libc::tm) -> i64 {
    tm.tm_isdst = -1;
    unsafe { libc::mktime(tm) }
}
fn parse_ymd_unix(s: &str) -> Option<i64> {
    Some(local_time(&mut date_parts(s)?))
}
fn date_parts(s: &str) -> Option<libc::tm> {
    let mut parts = s.split('-');
    let y: i32 = parts.next()?.parse().ok()?;
    let m: i32 = parts.next()?.parse().ok()?;
    let d: i32 = parts.next()?.parse().ok()?;
    if !(1970..=2100).contains(&y) || !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    tm.tm_year = y - 1900;
    tm.tm_mon = m - 1;
    tm.tm_mday = d;
    local_time(&mut tm);
    (parts.next().is_none() && tm.tm_year == y - 1900 && tm.tm_mon == m - 1 && tm.tm_mday == d)
        .then_some(tm)
}

// ---------------------------------------------------------------------------
// Search Request, Compact Hit Reference & Incremental Narrowing Cache
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchOptions {
    pub query: String,
    pub scope: ScopeFilter,
    pub volume_uuid: Option<String>,
    pub show_hidden: bool,
    pub pinyin_enabled: bool,
    pub sort_col: SortColumn,
    pub sort_order: SortOrder,
    pub limit: usize,
}

/// Row identifiers are scoped to a volume layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct HitRef {
    pub revision: u32,
    pub volume_idx: u16,
    pub score: u16,
    pub node_id: u32,
}

#[derive(Debug, Clone)]
pub struct SearchResult {
    pub invalid: bool,
    pub hits: Vec<HitRef>,
    pub total_matched: usize,
    pub elapsed_us: u64,
    pub narrowed_from_cache: bool,
    pub cancelled: bool,
    pub highlight_terms: Vec<TextNeedle>,
}

#[derive(Debug, Default)]
pub struct NarrowingCache {
    generation: u64,
    previous: Option<(SearchOptions, ParsedQuery)>,
    cursors: Vec<Cursor>,
    total: usize,
    hits: Vec<HitRef>,
}
impl NarrowingCache {
    pub fn clear(&mut self) {
        *self = Self::default();
    }
    // Every previous AND term must be implied by a current term. Never narrow
    // on text that merely looks like an unfinished operator, regex or negation.
    fn candidates(
        &self,
        generation: u64,
        opts: &SearchOptions,
        next: &ParsedQuery,
    ) -> Option<&[HitRef]> {
        let (old, parsed) = self.previous.as_ref()?;
        if parsed.is_empty()
            || self.total != self.hits.len()
            || generation != self.generation
            || old.scope != opts.scope
            || old.volume_uuid != opts.volume_uuid
            || old.show_hidden != opts.show_hidden
            || old.pinyin_enabled != opts.pinyin_enabled
            || next.invalid
        {
            return None;
        }
        parsed
            .clauses
            .iter()
            .all(|a| {
                !a.negated
                    && next.clauses.iter().any(|b| {
                        !b.negated
                            && match (&a.clause, &b.clause) {
                                (Clause::NameAny(x), Clause::NameAny(y)) => {
                                    x.len() == 1
                                        && y.len() == 1
                                        && y[0].lower.starts_with(&x[0].lower)
                                }
                                (Clause::Exts(x), Clause::Exts(y)) => {
                                    y.iter().all(|ext| x.contains(ext))
                                }
                                (Clause::FoldersOnly, Clause::FoldersOnly)
                                | (Clause::FilesOnly, Clause::FilesOnly) => true,
                                _ => false,
                            }
                    })
            })
            .then_some(&self.hits)
    }

    /// Refresh the ranked prefix using only IDs edited since this exact view.
    /// Node IDs are immutable within a layout except for directory mtimes.
    /// Time predicates must be re-evaluated across the full index.
    fn refresh(
        &self,
        engine: &IndexEngine,
        opts: &SearchOptions,
        parsed: &ParsedQuery,
        cmp: &Compare<'_>,
        limit: usize,
    ) -> Option<TopHits> {
        if self.generation == engine.generation()
            || &self.previous.as_ref()?.0 != opts
            || self.cursors.len() != engine.volumes.len()
            || parsed
                .clauses
                .iter()
                .any(|c| matches!(c.clause, Clause::Modified(_)))
        {
            return None;
        }
        let mut touched = HashSet::new();
        let mut total = self.total;
        let mut promoted = Vec::new();
        for (vi, (vol, &cursor)) in engine.volumes.iter().zip(&self.cursors).enumerate() {
            let edits = vol.edits_since(cursor)?;
            if opts
                .volume_uuid
                .as_ref()
                .is_some_and(|id| id != &vol.meta.uuid)
            {
                continue;
            }
            let Some(base) = vol.base.as_deref() else {
                continue;
            };
            let matcher = Matcher::new(parsed, opts, vol, base);
            let mut parent = None;
            for edit in edits {
                // The first edit tells us if the ID existed before this batch.
                // Read final liveness once, even if it was added and removed.
                let key = (vi as u16, edit.id);
                if !touched.insert(key) {
                    continue;
                }
                let Some(score) = matcher.score(edit.id, &mut parent) else {
                    continue;
                };
                if !edit.inserted {
                    total = total.checked_sub(1)?;
                }
                if vol.live(edit.id) {
                    total += 1;
                    promoted.push(HitRef {
                        revision: vol.revision,
                        volume_idx: vi as u16,
                        node_id: edit.id,
                        score,
                    });
                }
            }
        }
        let mut rows = Vec::with_capacity(limit.min(self.hits.len() + promoted.len()));
        rows.extend(
            self.hits
                .iter()
                .copied()
                .filter(|h| !touched.contains(&(h.volume_idx, h.node_id))),
        );
        // The last surviving ranked hit is the only safe bound on an unseen
        // tail. Edits that fall below that bound cannot displace hidden hits.
        if self.total > self.hits.len() {
            let boundary = rows.last()?;
            promoted.retain(|h| cmp(h, boundary).is_lt());
        }
        // Only edited IDs need sorting. Copy consecutive runs from the old
        // order directly. A small edit now costs O(n) inexpensive ID checks
        // and O(log n) comparisons of names, timestamps or scores.
        promoted.sort_unstable_by(cmp);
        if !promoted.is_empty() {
            // Merge backwards so a large edit never requires a second copy of
            // the ranked prefix and a wide batch never shifts it repeatedly.
            let mut end = rows.len();
            rows.resize(end + promoted.len(), promoted[0]);
            for (i, next) in promoted.into_iter().enumerate().rev() {
                let pos = rows[..end].partition_point(|h| cmp(h, &next).is_lt());
                rows.copy_within(pos..end, pos + i + 1);
                rows[pos + i] = next;
                end = pos;
            }
            rows.truncate(limit);
        }
        if rows.len() < opts.limit.max(1).min(total) {
            return None;
        }
        Some(TopHits { rows, total })
    }
}
type Compare<'a> = dyn Fn(&HitRef, &HitRef) -> std::cmp::Ordering + Sync + 'a;
#[derive(Default)]
struct TopHits {
    rows: Vec<HitRef>,
    total: usize,
}
impl TopHits {
    fn trim(&mut self, limit: usize, cmp: &Compare<'_>) {
        if self.rows.len() > limit {
            self.rows.select_nth_unstable_by(limit, cmp);
            self.rows.truncate(limit);
        }
    }
    fn collect(&mut self, hit: HitRef, limit: usize, cmp: &Compare<'_>) {
        self.total += 1;
        self.rows.push(hit);
        if self.rows.len() >= limit.saturating_mul(2).max(1024) {
            self.trim(limit, cmp);
        }
    }
    fn merge(&mut self, other: Self, limit: usize, cmp: &Compare<'_>) {
        self.total += other.total;
        self.rows.extend(other.rows);
        self.trim(limit, cmp);
    }
}

struct Matcher<'a> {
    parsed: &'a ParsedQuery,
    opts: &'a SearchOptions,
    vol: &'a VolumeStore,
    base: &'a VolumeSnapshot,
    exts: Vec<Vec<u16>>,
}
impl<'a> Matcher<'a> {
    fn new(
        parsed: &'a ParsedQuery,
        opts: &'a SearchOptions,
        vol: &'a VolumeStore,
        base: &'a VolumeSnapshot,
    ) -> Self {
        let exts = parsed
            .clauses
            .iter()
            .map(|pc| match &pc.clause {
                Clause::Exts(es) => es.iter().filter_map(|ext| base.ext_id(ext)).collect(),
                _ => Vec::new(),
            })
            .collect();
        Self {
            parsed,
            opts,
            vol,
            base,
            exts,
        }
    }

    #[inline]
    fn score(&self, id: u32, last_parent: &mut Option<(u32, String)>) -> Option<u16> {
        let vol = self.vol;
        let flags = vol.node_flags(id);
        if (!self.opts.show_hidden && flags_is_hidden(flags))
            || self
                .opts
                .scope
                .category()
                .is_some_and(|c| c != flags_category(flags))
        {
            return None;
        }
        if self.parsed.is_empty() {
            return Some(100);
        }
        let mut score = 0u16;
        let mut py = None;
        for (i, pc) in self.parsed.clauses.iter().enumerate() {
            let matched = match &pc.clause {
                Clause::FoldersOnly => flags_is_dir(flags),
                Clause::FilesOnly => !flags_is_dir(flags),
                Clause::Exts(exts) => {
                    if is_delta_id(id) {
                        vol.node_ext(id)
                            .is_some_and(|e| exts.iter().any(|x| x == e))
                    } else {
                        self.exts[i].contains(&self.base.node_ext_id(id))
                    }
                }
                Clause::Size(test) => !flags_is_dir(flags) && test.matches(vol.node_size(id)),
                Clause::Modified(test) => test.matches(vol.node_mtime(id)),
                Clause::Regex(re) => re.is_match(vol.node_name(id)),
                Clause::PathContains(pattern) => {
                    let parent = vol.node_parent(id);
                    if last_parent.as_ref().is_none_or(|(p, _)| *p != parent) {
                        *last_parent = Some((
                            parent,
                            vol.reconstruct_parent_path(id)
                                .to_string_lossy()
                                .to_lowercase(),
                        ));
                    }
                    last_parent.as_ref()?.1.contains(pattern)
                }
                Clause::NameAny(alts) => {
                    let name = if is_delta_id(id) {
                        vol.node_name(id).as_bytes()
                    } else {
                        self.base.name_bytes(id)
                    };
                    let mut best = 0;
                    for needle in alts {
                        if let Some(pos) = find_name_match(name, needle) {
                            best = best.max(if pos != 0 {
                                160
                            } else if name.len() == needle.lower.len() {
                                400
                            } else {
                                260
                            });
                        } else if self.opts.pinyin_enabled
                            && flags_has_non_ascii(flags)
                            && needle.pinyin_eligible
                            && let Some((init, full)) =
                                *py.get_or_insert_with(|| vol.node_pinyin(id))
                        {
                            let term = needle.lower.as_bytes();
                            if memchr::memmem::find(init, term).is_some() {
                                best = best.max(150);
                            } else if memchr::memmem::find(full, term).is_some() {
                                best = best.max(120);
                            }
                        }
                    }
                    if !pc.negated {
                        score = score.saturating_add(best);
                    }
                    best > 0
                }
            };
            if matched == pc.negated {
                return None;
            }
        }
        let len = if is_delta_id(id) {
            vol.node_name(id).len()
        } else {
            self.base.name_bytes(id).len()
        };
        Some(score.saturating_add(64u16.saturating_sub(len as u16)))
    }
}

/// Counts for all sidebar scopes. Other files contribute only to All.
pub type ScopeCounts = [usize; ScopeFilter::ALL_SCOPES.len()];

#[derive(Debug, Default)]
pub struct ScopeCountCache {
    previous: Option<(SearchOptions, i64, ParsedQuery)>,
    generation: u64,
    cursors: Vec<Cursor>,
    counts: ScopeCounts,
}

impl ScopeCountCache {
    fn same_query(&self, opts: &SearchOptions, now_secs: i64) -> bool {
        self.previous.as_ref().is_some_and(|(old, now, parsed)| {
            old.query == opts.query
                && old.volume_uuid == opts.volume_uuid
                && old.show_hidden == opts.show_hidden
                && old.pinyin_enabled == opts.pinyin_enabled
                && (*now == now_secs
                    || !parsed
                        .clauses
                        .iter()
                        .any(|c| matches!(c.clause, Clause::Modified(_))))
        })
    }

    pub fn get(
        &self,
        engine: &IndexEngine,
        opts: &SearchOptions,
        now_secs: i64,
    ) -> Option<ScopeCounts> {
        (self.generation == engine.generation() && self.same_query(opts, now_secs))
            .then_some(self.counts)
    }

    fn refresh(
        &self,
        engine: &IndexEngine,
        opts: &SearchOptions,
        now_secs: i64,
        cancelled: &impl Fn() -> bool,
    ) -> Option<ScopeCounts> {
        let (_, _, parsed) = self.previous.as_ref()?;
        if !self.same_query(opts, now_secs)
            || self.cursors.len() != engine.volumes.len()
            || parsed.invalid
            // A directory's mtime can change in place, so its old match cannot
            // be recovered from the latest version.
            || parsed.clauses.iter().any(|c| matches!(c.clause, Clause::Modified(_)))
        {
            return None;
        }
        let mut counts = self.counts;
        let mut touched = HashSet::new();
        for (vi, (vol, &cursor)) in engine.volumes.iter().zip(&self.cursors).enumerate() {
            let edits = vol.edits_since(cursor)?;
            if opts
                .volume_uuid
                .as_ref()
                .is_some_and(|id| id != &vol.meta.uuid)
            {
                continue;
            }
            let Some(base) = vol.base.as_deref() else {
                continue;
            };
            let matcher = Matcher::new(parsed, opts, vol, base);
            let mut parent = None;
            for edit in edits {
                if cancelled() {
                    return None;
                }
                if !touched.insert((vi, edit.id)) || matcher.score(edit.id, &mut parent).is_none() {
                    continue;
                }
                let category = flags_category(vol.node_flags(edit.id)) as usize;
                if !edit.inserted {
                    counts[0] = counts[0].checked_sub(1)?;
                    if category != 0 {
                        counts[category] = counts[category].checked_sub(1)?;
                    }
                }
                if vol.live(edit.id) {
                    counts[0] += 1;
                    if category != 0 {
                        counts[category] += 1;
                    }
                }
            }
        }
        Some(counts)
    }
}

/// Count every category on demand, without sorting or materializing rows.
/// Small subsequent index changes use the bounded edit history.
pub fn execute_scope_counts(
    engine: &IndexEngine,
    options: &SearchOptions,
    now_secs: i64,
    cancel_gen: &AtomicU64,
    my_gen: u64,
    cache: &mut ScopeCountCache,
) -> Option<ScopeCounts> {
    let mut opts = options.clone();
    opts.scope = ScopeFilter::All;
    let cancelled = || cancel_gen.load(Ordering::Relaxed) != my_gen;
    if cancelled() {
        return None;
    }
    if let Some(counts) = cache.get(engine, &opts, now_secs) {
        return Some(counts);
    }
    let parsed = ParsedQuery::parse(&opts.query, now_secs);
    let counts = cache
        .refresh(engine, &opts, now_secs, &cancelled)
        .unwrap_or_else(|| {
            let mut counts = [0; ScopeFilter::ALL_SCOPES.len()];
            for vol in &engine.volumes {
                if cancelled() || parsed.invalid {
                    break;
                }
                if opts
                    .volume_uuid
                    .as_ref()
                    .is_some_and(|id| id != &vol.meta.uuid)
                {
                    continue;
                }
                let Some(base) = vol.base.as_deref() else {
                    continue;
                };
                let matcher = Matcher::new(&parsed, &opts, vol, base);
                let n = base.len() + vol.delta.len();
                let range = |lo: usize, hi: usize| {
                    let mut part = [0usize; ScopeFilter::ALL_SCOPES.len()];
                    let mut parent = None;
                    for i in lo..hi {
                        if i & 1023 == 0 && cancelled() {
                            break;
                        }
                        let id = if i < base.len() {
                            i as u32
                        } else {
                            make_delta_id(i - base.len())
                        };
                        if vol.live(id) && matcher.score(id, &mut parent).is_some() {
                            part[0] += 1;
                            let category = flags_category(vol.node_flags(id)) as usize;
                            if category != 0 {
                                part[category] += 1;
                            }
                        }
                    }
                    part
                };
                let mut merge = |part: ScopeCounts| {
                    for (total, add) in counts.iter_mut().zip(part) {
                        *total += add;
                    }
                };
                if n < PARALLEL_THRESHOLD {
                    merge(range(0, n));
                } else {
                    let chunk = n.div_ceil(PARALLEL_SHARDS);
                    std::thread::scope(|scope| {
                        let threads: Vec<_> = (0..n)
                            .step_by(chunk)
                            .map(|lo| scope.spawn(move || range(lo, n.min(lo + chunk))))
                            .collect();
                        for task in threads {
                            merge(task.join().expect("count shard"));
                        }
                    });
                }
            }
            counts
        });
    if cancelled() {
        return None;
    }
    cache.previous = Some((opts, now_secs, parsed));
    cache.generation = engine.generation();
    cache.cursors = engine.volumes.iter().map(VolumeStore::cursor).collect();
    cache.counts = counts;
    Some(counts)
}

// Every candidate competes in the same order, including live changes and later
// volumes. Local top K sets are sufficient for an exact global top K.
pub fn execute_search(
    engine: &IndexEngine,
    opts: &SearchOptions,
    now_secs: i64,
    cancel_gen: &AtomicU64,
    my_gen: u64,
    cache: Option<&mut NarrowingCache>,
) -> SearchResult {
    let start = Instant::now();
    let parsed = ParsedQuery::parse(&opts.query, now_secs);
    let generation = engine.generation();
    let requested = opts.limit.max(1);
    let reusable = cache.is_some() && !parsed.invalid && requested <= MAX_CACHED_HITS;
    let limit = if reusable {
        (requested + REFRESH_RESERVE).min(MAX_CACHED_HITS)
    } else {
        requested
    };
    let candidates = cache
        .as_deref()
        .and_then(|c| c.candidates(generation, opts, &parsed));
    let narrowed = candidates.is_some();
    let cmp = comparator(engine, opts.sort_col, opts.sort_order, parsed.is_empty());
    let cancelled = || cancel_gen.load(Ordering::Relaxed) != my_gen;
    let mut found = cache
        .as_deref()
        .filter(|_| reusable && !cancelled())
        .and_then(|c| c.refresh(engine, opts, &parsed, &cmp, limit))
        .unwrap_or_else(|| {
            let mut found = TopHits::default();
            for (vi, vol) in engine.volumes.iter().enumerate() {
                if parsed.invalid || cancelled() {
                    break;
                }
                if opts
                    .volume_uuid
                    .as_ref()
                    .is_some_and(|u| u != &vol.meta.uuid)
                {
                    continue;
                }
                let Some(base) = vol.base.as_deref() else {
                    continue;
                };
                let matcher = Matcher::new(&parsed, opts, vol, base);
                let n = candidates.map_or_else(|| base.len() + vol.delta.len(), <[HitRef]>::len);
                let range = |lo: usize, hi: usize| {
                    let mut part = TopHits::default();
                    let mut parent = None;
                    for i in lo..hi {
                        if i & 1023 == 0 && cancelled() {
                            break;
                        }
                        let id = if let Some(hits) = candidates {
                            let h: HitRef = hits[i];
                            if h.volume_idx as usize != vi || h.revision != vol.revision {
                                continue;
                            }
                            h.node_id
                        } else if i < base.len() {
                            i as u32
                        } else {
                            make_delta_id(i - base.len())
                        };
                        if !vol.live(id) {
                            continue;
                        }
                        if let Some(score) = matcher.score(id, &mut parent) {
                            part.collect(
                                HitRef {
                                    revision: vol.revision,
                                    volume_idx: vi as u16,
                                    node_id: id,
                                    score,
                                },
                                limit,
                                &cmp,
                            );
                        }
                    }
                    part.trim(limit, &cmp);
                    part
                };
                if n < PARALLEL_THRESHOLD {
                    found.merge(range(0, n), limit, &cmp);
                } else {
                    let chunk = n.div_ceil(PARALLEL_SHARDS);
                    std::thread::scope(|scope| {
                        let threads: Vec<_> = (0..n)
                            .step_by(chunk)
                            .map(|lo| scope.spawn(move || range(lo, n.min(lo + chunk))))
                            .collect();
                        for task in threads {
                            found.merge(task.join().expect("search shard"), limit, &cmp);
                        }
                    });
                }
            }
            if !cancelled() {
                found.trim(limit, &cmp);
                found.rows.sort_unstable_by(cmp);
            }
            found
        });
    let stopped = cancelled();
    if let Some(c) = cache {
        if !stopped && reusable {
            c.cursors = engine.volumes.iter().map(VolumeStore::cursor).collect();
            c.total = found.total;
            c.previous = Some((opts.clone(), parsed.clone()));
            c.generation = generation;
            c.hits.clone_from(&found.rows);
        } else {
            c.clear();
        }
    }
    found.rows.truncate(requested);
    if stopped {
        found = TopHits::default();
    }
    SearchResult {
        invalid: parsed.invalid,
        hits: found.rows,
        total_matched: found.total,
        elapsed_us: start.elapsed().as_micros() as u64,
        narrowed_from_cache: narrowed,
        cancelled: stopped,
        highlight_terms: parsed.highlight_terms,
    }
}

/// SIMD-accelerated ASCII case-insensitive substring match (`memchr2`) with UTF-8 fallback.
#[inline]
pub fn find_name_match(hay: &[u8], needle: &TextNeedle) -> Option<usize> {
    let nb = needle.lower.as_bytes();
    let nlen = nb.len();
    if nlen == 0 {
        return Some(0);
    }
    if hay.len() < nlen {
        return None;
    }
    if needle.is_ascii {
        let a_idx = needle.anchor_idx;
        let max_anchor = hay.len() - (nlen - a_idx);
        let mut cursor = a_idx;
        while cursor <= max_anchor {
            let rel = memchr::memchr2(
                needle.anchor_lo,
                needle.anchor_hi,
                &hay[cursor..=max_anchor],
            )?;
            let anchor_pos = cursor + rel;
            let start = anchor_pos - a_idx;
            if hay[start..start + nlen].eq_ignore_ascii_case(nb) {
                return Some(start);
            }
            cursor = anchor_pos + 1;
        }
        None
    } else {
        let hay_str = std::str::from_utf8(hay).ok()?;
        if let Some(pos) = memchr::memmem::find(hay, nb) {
            return Some(pos);
        }
        hay_str.to_lowercase().find(&needle.lower)
    }
}

fn comparator(
    engine: &IndexEngine,
    col: SortColumn,
    order: SortOrder,
    empty_query: bool,
) -> impl Fn(&HitRef, &HitRef) -> std::cmp::Ordering + Sync + '_ {
    let effective_col = if empty_query && col == SortColumn::Relevance {
        SortColumn::Modified
    } else {
        col
    };

    move |a: &HitRef, b: &HitRef| -> std::cmp::Ordering {
        let va = &engine.volumes[a.volume_idx as usize];
        let vb = &engine.volumes[b.volume_idx as usize];
        let primary = match effective_col {
            SortColumn::Relevance => b
                .score
                .cmp(&a.score)
                .then_with(|| vb.node_mtime(b.node_id).cmp(&va.node_mtime(a.node_id))),
            SortColumn::Size => {
                let sa = va.node_size(a.node_id);
                let sb = vb.node_size(b.node_id);
                match order {
                    SortOrder::Asc => sa.cmp(&sb),
                    SortOrder::Desc => sb.cmp(&sa),
                }
            }
            SortColumn::Modified => {
                let ma = va.node_mtime(a.node_id);
                let mb = vb.node_mtime(b.node_id);
                match order {
                    SortOrder::Asc => ma.cmp(&mb),
                    SortOrder::Desc => mb.cmp(&ma),
                }
            }
            SortColumn::Name => {
                let na = va.node_name(a.node_id);
                let nb = vb.node_name(b.node_id);
                match order {
                    SortOrder::Asc => na.cmp(nb),
                    SortOrder::Desc => nb.cmp(na),
                }
            }
        };
        primary
            .then_with(|| a.volume_idx.cmp(&b.volume_idx))
            .then_with(|| a.node_id.cmp(&b.node_id))
    }
}

// ---------------------------------------------------------------------------
// On-Demand Visible Row Materialization (called ONLY for ~25 visible rows!)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Eq, PartialEq)]
pub struct DisplayRowData {
    pub target: crate::core::model::FileTarget,
    pub hit: HitRef,
    pub name: String,
    pub parent_display: String,
    pub full_path: PathBuf,
    pub volume_name: String,
    pub online: bool,
    pub is_dir: bool,
    pub is_dataless: bool,
    pub category: FileCategory,
    pub ext: Option<String>,
    pub size: u64,
    pub mtime: i64,
    /// Non-overlapping UTF-8 byte ranges inside `name` to accent-highlight.
    pub highlight_ranges: Vec<(usize, usize)>,
}

impl DisplayRowData {
    pub fn is_current(&self, engine: &IndexEngine) -> bool {
        self.online
            && engine
                .volumes
                .get(self.hit.volume_idx as usize)
                .is_some_and(|v| {
                    v.meta.online
                        && self.target.volume == v.meta.uuid
                        && self.hit.revision == v.revision
                        && v.live(self.hit.node_id)
                        && v.node_identity(self.hit.node_id) == self.target.id
                        && v.reconstruct_path(self.hit.node_id) == self.target.path
                })
    }
}

pub fn materialize_row(
    engine: &IndexEngine,
    hit: HitRef,
    highlight_terms: &[TextNeedle],
    pinyin_enabled: bool,
    home_prefix: Option<&str>,
) -> Option<DisplayRowData> {
    let vol = engine.volumes.get(hit.volume_idx as usize)?;
    if vol.revision != hit.revision || !vol.live(hit.node_id) {
        return None;
    }
    let name = vol.node_name(hit.node_id).to_string();
    let full_path = vol.reconstruct_path(hit.node_id);
    let parent_raw = vol.reconstruct_parent_path(hit.node_id);
    let parent_str = parent_raw.to_string_lossy();
    let parent_display = match home_prefix {
        Some(home) if parent_str == home => "~".to_string(),
        Some(home)
            if parent_str.starts_with(home)
                && parent_str.as_bytes().get(home.len()) == Some(&b'/') =>
        {
            format!("~{}", &parent_str[home.len()..])
        }
        _ => parent_str.into_owned(),
    };
    let flags = vol.node_flags(hit.node_id);
    let highlight_ranges = compute_highlight_ranges(&name, highlight_terms, pinyin_enabled);

    Some(DisplayRowData {
        target: crate::core::model::FileTarget {
            volume: vol.meta.uuid.clone(),
            path: full_path.clone(),
            id: vol.node_identity(hit.node_id),
            dataless: crate::core::model::flags_is_dataless(flags),
            symlink: flags & crate::core::model::FLAG_IS_SYMLINK != 0,
        },
        hit,
        name,
        parent_display,
        full_path,
        volume_name: vol.meta.name.clone(),
        online: vol.meta.online,
        is_dir: flags_is_dir(flags),
        is_dataless: crate::core::model::flags_is_dataless(flags),
        category: flags_category(flags),
        ext: vol.node_ext(hit.node_id).map(str::to_string),
        size: vol.node_size(hit.node_id),
        mtime: vol.node_mtime(hit.node_id),
        highlight_ranges,
    })
}

pub fn compute_highlight_ranges(
    name: &str,
    terms: &[TextNeedle],
    pinyin_enabled: bool,
) -> Vec<(usize, usize)> {
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    let bytes = name.as_bytes();
    for needle in terms {
        if let Some(pos) = find_name_match(bytes, needle) {
            let end = (pos + needle.lower.len()).min(name.len());
            if name.is_char_boundary(pos) && name.is_char_boundary(end) {
                ranges.push((pos, end));
                continue;
            }
        }
        if pinyin_enabled && needle.pinyin_eligible {
            ranges.extend(find_pinyin_highlight_ranges(name, &needle.lower));
        }
    }
    if ranges.len() <= 1 {
        return ranges;
    }
    ranges.sort_unstable_by_key(|r| r.0);
    let mut merged: Vec<(usize, usize)> = Vec::with_capacity(ranges.len());
    for (s, e) in ranges {
        if let Some(last) = merged.last_mut()
            && s <= last.1
        {
            last.1 = last.1.max(e);
        } else {
            merged.push((s, e));
        }
    }
    merged
}

#[cfg(test)]
mod calendar_tests {
    use super::*;
    #[test]
    fn local_calendar_boundaries_are_not_rolling_windows() {
        let day = |s| parse_ymd_unix(s).unwrap();
        let now = day("2024-03-01") + 11 * 3600;
        for (q, start, end) in [
            ("today", "2024-03-01", "2024-03-02"),
            ("yesterday", "2024-02-29", "2024-03-01"),
            ("thismonth", "2024-03-01", "2024-04-01"),
            ("thisweek", "2024-02-26", "2024-03-04"),
            ("2024", "2024-01-01", "2025-01-01"),
        ] {
            let p = parse_time_predicate(q, now).unwrap();
            assert!(p.matches(day(start)) && p.matches(day(end) - 1), "{q}");
            assert!(!p.matches(day(start) - 1) && !p.matches(day(end)), "{q}");
        }
        assert!(
            parse_time_predicate("24h", now)
                .unwrap()
                .matches(now - 86_400)
        );
        assert!(
            !parse_time_predicate("today", now)
                .unwrap()
                .matches(now - 86_400)
        );
    }
    #[test]
    fn units_and_malformed_filters() {
        assert_eq!(parse_size_bytes("1mb"), Some(1_000_000));
        assert_eq!(parse_size_bytes("1MiB"), Some(1_048_576));
        assert_eq!(parse_size_bytes("1.5 GB"), Some(1_500_000_000));
        for bad in [
            "ext:",
            "size:unknown",
            "dm:2023-02-29",
            "in:",
            "/[/",
            "size:>",
            "dm:00",
        ] {
            assert!(ParsedQuery::parse(bad, 1_700_000_000).invalid, "{bad}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::model::VolumeMeta;
    use crate::core::snapshot::{ROOT_PARENT, SnapshotBuilder};

    fn test_engine() -> IndexEngine {
        let meta = VolumeMeta {
            uuid: "TEST-MAC".to_string(),
            name: "Macintosh HD".to_string(),
            mount_point: PathBuf::from("/"),
            online: true,
            removable: false,
            last_event_id: 1,
            indexed_at: 1_765_800_000,
            node_count: 0,
            skipped_permission_dirs: 0,
        };
        let mut b = SnapshotBuilder::new(meta, std::env::temp_dir());
        let users = b
            .push(
                Default::default(),
                ROOT_PARENT,
                "Users",
                true,
                false,
                false,
                false,
                0,
                1000,
                true,
            )
            .unwrap();
        let docs = b
            .push(
                Default::default(),
                users,
                "Documents",
                true,
                false,
                false,
                false,
                0,
                1000,
                true,
            )
            .unwrap();
        let target = b
            .push(
                Default::default(),
                users,
                "target",
                true,
                false,
                false,
                false,
                0,
                1000,
                true,
            )
            .unwrap();
        b.push(
            Default::default(),
            docs,
            "2026年12月_报销发票_差旅.pdf",
            false,
            false,
            false,
            false,
            2_400_000,
            1_765_800_000,
            true,
        )
        .unwrap();
        b.push(
            Default::default(),
            docs,
            "会议纪要.docx",
            false,
            false,
            false,
            false,
            120_000,
            1_765_700_000,
            true,
        )
        .unwrap();
        b.push(
            Default::default(),
            target,
            "capo_debug_build.pdf",
            false,
            false,
            false,
            false,
            5_000_000,
            1_765_800_000,
            true,
        )
        .unwrap();
        b.push(
            Default::default(),
            docs,
            ".hidden_secret.pdf",
            false,
            true,
            false,
            false,
            2_000_000,
            1_765_800_000,
            true,
        )
        .unwrap();

        let snap = b.build_in_memory().unwrap();
        let mut engine = IndexEngine::new();
        engine.replace_volume_snapshot(snap, true);
        engine
    }

    #[test]
    fn everything_syntax_pinyin_and_narrowing_work_together() {
        let engine = test_engine();
        let cancel_gen = AtomicU64::new(1);
        let mut cache = NarrowingCache::default();

        // 1. Pinyin initials + ext + size
        let opts1 = SearchOptions {
            query: "bx ext:pdf".to_string(),
            scope: ScopeFilter::Document,
            volume_uuid: None,
            show_hidden: false,
            pinyin_enabled: true,
            sort_col: SortColumn::Modified,
            sort_order: SortOrder::Desc,
            limit: INITIAL_RESULTS,
        };
        let r1 = execute_search(
            &engine,
            &opts1,
            1_765_800_100,
            &cancel_gen,
            1,
            Some(&mut cache),
        );
        assert_eq!(r1.total_matched, 1);
        assert!(!r1.narrowed_from_cache);

        // 2. Narrowing refinement hits the cache!
        let opts2 = SearchOptions {
            query: "bx ext:pdf fp size:>1m".to_string(),
            ..opts1.clone()
        };
        let r2 = execute_search(
            &engine,
            &opts2,
            1_765_800_100,
            &cancel_gen,
            1,
            Some(&mut cache),
        );
        assert_eq!(r2.total_matched, 1);
        assert!(r2.narrowed_from_cache);

        let row = materialize_row(&engine, r2.hits[0], &r2.highlight_terms, true, None).unwrap();
        assert_eq!(row.name, "2026年12月_报销发票_差旅.pdf");
        assert_eq!(row.highlight_ranges.len(), 1); // merged adjacent 报销 + 发票
        assert_eq!(
            &row.name[row.highlight_ranges[0].0..row.highlight_ranges[0].1],
            "报销发票"
        );

        // 3. Negated exclusion + path filter
        let opts3 = SearchOptions {
            query: "ext:pdf !capo in:Documents".to_string(),
            scope: ScopeFilter::All,
            volume_uuid: None,
            show_hidden: false,
            pinyin_enabled: true,
            sort_col: SortColumn::Relevance,
            sort_order: SortOrder::Desc,
            limit: INITIAL_RESULTS,
        };
        let r3 = execute_search(&engine, &opts3, 1_765_800_100, &cancel_gen, 1, None);
        assert_eq!(r3.total_matched, 1);
    }

    #[test]
    fn benchmark_one_million_files_search_speed_and_size() {
        // Synthetic 200k-node fast CI verification (scales linearly to 1M).
        // Run `-- --ignored --nocapture` for full 1,000,000-node hardware benchmark.
        let count = 200_000usize;
        let meta = VolumeMeta {
            uuid: "BENCH".to_string(),
            name: "Bench".to_string(),
            mount_point: PathBuf::from("/"),
            online: true,
            removable: false,
            last_event_id: 1,
            indexed_at: 1_765_800_000,
            node_count: 0,
            skipped_permission_dirs: 0,
        };
        let mut b = SnapshotBuilder::new(meta, std::env::temp_dir());
        let root = b
            .push(
                Default::default(),
                ROOT_PARENT,
                "Users",
                true,
                false,
                false,
                false,
                0,
                1000,
                false,
            )
            .unwrap();
        for i in 0..(count - 1) {
            let name = if i % 20_000 == 0 {
                format!("2026_报销发票_{i}.pdf")
            } else {
                format!("module_asset_file_{i}.rs")
            };
            b.push(
                Default::default(),
                root,
                &name,
                false,
                false,
                false,
                false,
                (i as u64) * 16 + 1024,
                1_765_800_000 - (i as i64),
                true,
            )
            .unwrap();
        }
        let snap = b.build_in_memory().unwrap();
        let bytes_per_node = snap.file_bytes_len() as f64 / count as f64;
        assert!(
            bytes_per_node < 64.0,
            "expected compact SoA snapshot (<64 B/node), got {bytes_per_node:.1}"
        );

        let mut engine = IndexEngine::new();
        engine.replace_volume_snapshot(snap, true);
        let cancel_gen = AtomicU64::new(1);
        let opts = SearchOptions {
            query: "bx fp ext:pdf".to_string(),
            scope: ScopeFilter::All,
            volume_uuid: None,
            show_hidden: false,
            pinyin_enabled: true,
            sort_col: SortColumn::Modified,
            sort_order: SortOrder::Desc,
            limit: INITIAL_RESULTS,
        };
        let res = execute_search(&engine, &opts, 1_765_800_100, &cancel_gen, 1, None);
        assert_eq!(res.total_matched, 10);
    }

    #[test]
    #[ignore]
    fn benchmark_one_million_files_full_hardware() {
        let count = 1_000_000usize;
        let meta = VolumeMeta {
            uuid: "BENCH-1M".to_string(),
            name: "Bench-1M".to_string(),
            mount_point: PathBuf::from("/"),
            online: true,
            removable: false,
            last_event_id: 1,
            indexed_at: 1_765_800_000,
            node_count: 0,
            skipped_permission_dirs: 0,
        };
        let t_build = Instant::now();
        let mut b = SnapshotBuilder::new(meta, std::env::temp_dir());
        let root = b
            .push(
                Default::default(),
                ROOT_PARENT,
                "Users",
                true,
                false,
                false,
                false,
                0,
                1000,
                false,
            )
            .unwrap();
        for i in 0..(count - 1) {
            let name = if i % 50_000 == 0 {
                format!("2026年_报销发票_{i}.pdf")
            } else {
                format!("src_component_item_{i}.rs")
            };
            b.push(
                Default::default(),
                root,
                &name,
                false,
                false,
                false,
                false,
                (i as u64) * 32 + 512,
                1_765_800_000 - (i as i64),
                true,
            )
            .unwrap();
        }
        let tmp = tempfile::tempdir().unwrap();
        let path = crate::core::snapshot::snapshot_path_for_uuid(tmp.path(), "BENCH-1M");
        let snap = b.write_atomic_and_open(&path).unwrap();
        let build_ms = t_build.elapsed().as_millis();
        let file_mb = snap.file_bytes_len() as f64 / (1024.0 * 1024.0);

        let t_open = Instant::now();
        let reopened = VolumeSnapshot::open_mmap(&path).unwrap();
        let open_ms = t_open.elapsed().as_millis();

        let mut engine = IndexEngine::new();
        engine.replace_volume_snapshot(reopened, true);
        let cancel_gen = AtomicU64::new(1);
        let mut cache = NarrowingCache::default();

        let q1 = SearchOptions {
            query: "component_item_999".to_string(),
            scope: ScopeFilter::All,
            volume_uuid: None,
            show_hidden: false,
            pinyin_enabled: true,
            sort_col: SortColumn::Relevance,
            sort_order: SortOrder::Desc,
            limit: INITIAL_RESULTS,
        };
        let r1 = execute_search(
            &engine,
            &q1,
            1_765_800_100,
            &cancel_gen,
            1,
            Some(&mut cache),
        );

        let q2 = SearchOptions {
            query: "component_item_9995".to_string(),
            ..q1.clone()
        };
        let r2 = execute_search(
            &engine,
            &q2,
            1_765_800_100,
            &cancel_gen,
            1,
            Some(&mut cache),
        );

        let q3 = SearchOptions {
            query: "bx fp ext:pdf".to_string(),
            ..q1.clone()
        };
        let r3 = execute_search(&engine, &q3, 1_765_800_100, &cancel_gen, 1, None);

        println!(
            "[1M BENCH] sidx={file_mb:.2} MiB ({:.1} B/node) | build+commit={build_ms} ms | cold_mmap_open={open_ms} ms | full_scan={} us ({} hits) | narrowed={} us ({} hits) | pinyin+ext={} us ({} hits)",
            snap.file_bytes_len() as f64 / count as f64,
            r1.elapsed_us,
            r1.total_matched,
            r2.elapsed_us,
            r2.total_matched,
            r3.elapsed_us,
            r3.total_matched,
        );
        assert!(r2.narrowed_from_cache);
        assert_eq!(r3.total_matched, 20);

        // Repeated live updates must preserve exactly the same ordered prefix
        // and total as a fresh parallel scan, including changes below the cut.
        let live = SearchOptions {
            query: String::new(),
            sort_col: SortColumn::Modified,
            ..q1.clone()
        };
        let mut cached = Vec::new();
        let mut fresh = Vec::new();
        for i in 0..=12 {
            let update = crate::core::index::FreshChild {
                id: Default::default(),
                name: "Users".into(),
                is_dir: true,
                is_hidden: false,
                is_symlink: false,
                is_dataless: false,
                size: 0,
                mtime: if i % 2 == 0 { 1_790_000_000 + i } else { i },
            };
            assert!(engine.apply_dir_refresh(
                "BENCH-1M",
                std::path::Path::new("/"),
                Some(&[update]),
                2 + i as u64,
                true
            ));
            let from_cache = execute_search(
                &engine,
                &live,
                1_765_800_100,
                &cancel_gen,
                1,
                Some(&mut cache),
            );
            let reference = execute_search(&engine, &live, 1_765_800_100, &cancel_gen, 1, None);
            assert_eq!(from_cache.total_matched, count);
            assert_eq!(from_cache.hits, reference.hits);
            if i > 0 {
                cached.push(from_cache.elapsed_us);
                fresh.push(reference.elapsed_us);
            }
        }
        cached.sort_unstable();
        fresh.sort_unstable();
        println!(
            "[1M LIVE] 12 changes, full={} us incremental={} us (median), identical first {} / {}",
            fresh[6], cached[6], live.limit, count
        );
    }
}
