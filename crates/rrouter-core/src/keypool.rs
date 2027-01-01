use crate::{Fault, GatewayResult};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt;
use std::time::{Duration, Instant};

pub const MAX_BULK_IMPORT_BYTES: usize = 512 * 1024;
pub const MAX_BULK_IMPORT_LINES: usize = 1000;

pub fn mask_last4(secret: &str) -> String {
    let chars: Vec<char> = secret.trim().chars().collect();
    let len = chars.len();
    if len <= 4 {
        "****".to_string()
    } else if len <= 6 {
        let tail: String = chars[len - 2..].iter().collect();
        format!("**{tail}")
    } else {
        chars[len - 4..].iter().collect()
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct NewKey {
    pub label: String,
    pub secret: String,
}

impl fmt::Debug for NewKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "NewKey({}, <redacted>)", self.label)
    }
}

#[derive(Debug, Default)]
pub struct BulkParse {
    pub keys: Vec<NewKey>,

    pub duplicates: Vec<usize>,
    pub invalid: Vec<usize>,
}

fn unquote_csv_secret(raw: &str) -> Option<&str> {
    if raw.len() >= 2 && raw.starts_with('"') && raw.ends_with('"') {
        Some(&raw[1..raw.len() - 1])
    } else {
        None
    }
}

fn looks_like_secret_token(s: &str) -> bool {
    const PREFIXES: &[&str] = &[
        "sk-", "AIza", "gsk_", "xai-", "env:", "hf_", "rk_", "pk_", "rr_", "eyJ",
    ];
    PREFIXES.iter().any(|p| s.starts_with(p))
}

pub fn parse_bulk_checked(input: &str) -> GatewayResult<BulkParse> {
    if input.len() > MAX_BULK_IMPORT_BYTES {
        return Err(Fault::bad_request(format!(
            "bulk key input exceeds maximum size of {} bytes (got {} bytes)",
            MAX_BULK_IMPORT_BYTES,
            input.len()
        )));
    }
    let mut total_lines = 0usize;
    let mut active_lines = 0usize;
    for raw in input.lines() {
        total_lines += 1;
        if total_lines > MAX_BULK_IMPORT_LINES * 4 {
            return Err(Fault::bad_request(format!(
                "bulk key input exceeds maximum line limit ({MAX_BULK_IMPORT_LINES} keys)"
            )));
        }
        let line = raw.trim();
        if !line.is_empty() && !line.starts_with('#') {
            active_lines += 1;
            if active_lines > MAX_BULK_IMPORT_LINES {
                return Err(Fault::bad_request(format!(
                    "bulk key input exceeds maximum of {MAX_BULK_IMPORT_LINES} keys per import"
                )));
            }
        }
    }
    Ok(parse_bulk(input))
}

pub fn parse_bulk(input: &str) -> BulkParse {
    let mut out = BulkParse::default();
    let mut seen: HashSet<String> = HashSet::new();
    for (i, raw) in input.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (label, secret, allow_comma) = if let Some(unquoted) = unquote_csv_secret(line) {
            ("", unquoted, true)
        } else if let Some((l, s)) = line.split_once('\t') {
            let s = s.trim();
            let s = unquote_csv_secret(s).unwrap_or(s);
            (l.trim(), s, true)
        } else if let Some((l, s)) = line.split_once(',') {
            let l_trim = l.trim();
            let s_trim = s.trim();
            if let Some(unquoted) = unquote_csv_secret(s_trim) {
                (l_trim, unquoted, true)
            } else if looks_like_secret_token(l_trim) {
                ("", line, true)
            } else {
                (l_trim, s_trim, false)
            }
        } else {
            ("", line, false)
        };

        let invalid_secret = secret.is_empty()
            || secret.contains(char::is_whitespace)
            || (!allow_comma && secret.contains(','));

        if invalid_secret {
            out.invalid.push(i + 1);
        } else if !seen.insert(secret.to_string()) {
            out.duplicates.push(i + 1);
        } else {
            let label = if label.is_empty() {
                format!("key-{}", out.keys.len() + 1)
            } else {
                label.to_string()
            };
            out.keys.push(NewKey {
                label,
                secret: secret.to_string(),
            });
        }
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Rotation {
    #[default]
    RoundRobin,
    FillFirst,
    Weighted,
    LeastUsed,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct SlotLimits {
    pub weight: u32,
    pub rpm_limit: u32,
    pub tpm_limit: u64,
}

#[derive(Debug, Clone)]
pub struct SlotSnapshot {
    pub disabled: bool,
    pub cooldown_until: Option<Instant>,
    pub model_cooldowns: HashMap<String, Instant>,
    pub uses: u64,
    pub req_window: VecDeque<Instant>,
    pub tok_window: VecDeque<(Instant, u64)>,
    pub tok_window_sum: u64,
}

#[derive(Debug, Clone)]
struct Slot {
    disabled: bool,
    weight: u32,
    current_weight: i64,
    uses: u64,
    rpm_limit: u32,
    tpm_limit: u64,
    req_window: VecDeque<Instant>,
    tok_window: VecDeque<(Instant, u64)>,
    tok_window_sum: u64,
    cooldown_until: Option<Instant>,
    model_cooldowns: HashMap<String, Instant>,
}

impl Default for Slot {
    fn default() -> Self {
        Self {
            disabled: false,
            weight: 1,
            current_weight: 0,
            uses: 0,
            rpm_limit: 0,
            tpm_limit: 0,
            req_window: VecDeque::new(),
            tok_window: VecDeque::new(),
            tok_window_sum: 0,
            cooldown_until: None,
            model_cooldowns: HashMap::new(),
        }
    }
}

impl Slot {
    fn evict_expired(&mut self, now: Instant) {
        let cutoff = now.checked_sub(Duration::from_secs(60));
        if let Some(cut) = cutoff {
            while self.req_window.front().is_some_and(|&t| t <= cut) {
                self.req_window.pop_front();
            }
            while self.tok_window.front().is_some_and(|&(t, _)| t <= cut) {
                if let Some((_, toks)) = self.tok_window.pop_front() {
                    self.tok_window_sum = self.tok_window_sum.saturating_sub(toks);
                }
            }
        }
        self.model_cooldowns.retain(|_, &mut until| until > now);
    }

    fn is_available(&mut self, model: &str, now: Instant) -> bool {
        if self.disabled {
            return false;
        }
        if self.cooldown_until.is_some_and(|t| t > now) {
            return false;
        }
        if !model.is_empty() && self.model_cooldowns.get(model).is_some_and(|&t| t > now) {
            return false;
        }
        self.evict_expired(now);
        if self.rpm_limit > 0 && self.req_window.len() >= self.rpm_limit as usize {
            return false;
        }
        if self.tpm_limit > 0 && self.tok_window_sum >= self.tpm_limit {
            return false;
        }
        true
    }
}

#[derive(Debug)]
pub struct KeyPool {
    slots: Vec<Slot>,
    rotation: Rotation,
    next: usize,
}

impl KeyPool {
    pub fn new(len: usize, rotation: Rotation) -> Self {
        Self {
            slots: vec![Slot::default(); len],
            rotation,
            next: 0,
        }
    }

    pub fn with_limits(limits: &[SlotLimits], rotation: Rotation) -> Self {
        let slots = limits
            .iter()
            .map(|l| Slot {
                weight: l.weight.max(1),
                rpm_limit: l.rpm_limit,
                tpm_limit: l.tpm_limit,
                ..Slot::default()
            })
            .collect();
        Self {
            slots,
            rotation,
            next: 0,
        }
    }

    pub fn export_slot(&self, index: usize) -> Option<SlotSnapshot> {
        self.slots.get(index).map(|s| SlotSnapshot {
            disabled: s.disabled,
            cooldown_until: s.cooldown_until,
            model_cooldowns: s.model_cooldowns.clone(),
            uses: s.uses,
            req_window: s.req_window.clone(),
            tok_window: s.tok_window.clone(),
            tok_window_sum: s.tok_window_sum,
        })
    }

    pub fn restore_slot(&mut self, index: usize, snap: SlotSnapshot) {
        if let Some(s) = self.slots.get_mut(index) {
            s.cooldown_until = snap.cooldown_until;
            s.model_cooldowns = snap.model_cooldowns;
            s.uses = snap.uses;
            s.req_window = snap.req_window;
            s.tok_window = snap.tok_window;
            s.tok_window_sum = snap.tok_window_sum;
        }
    }

    pub fn slot_uses(&self, index: usize) -> u64 {
        self.slots.get(index).map(|s| s.uses).unwrap_or(0)
    }

    pub fn pick(&mut self, now: Instant) -> Option<usize> {
        self.pick_for_model("", now, |_| true)
    }

    pub fn pick_matching(
        &mut self,
        now: Instant,
        accept: impl FnMut(usize) -> bool,
    ) -> Option<usize> {
        self.pick_for_model("", now, accept)
    }

    pub fn pick_for_model(
        &mut self,
        model: &str,
        now: Instant,
        mut accept: impl FnMut(usize) -> bool,
    ) -> Option<usize> {
        let len = self.slots.len();
        if len == 0 {
            return None;
        }

        let found = match self.rotation {
            Rotation::RoundRobin => {
                let start = self.next % len;
                (0..len)
                    .map(|o| (start + o) % len)
                    .find(|&i| self.slots[i].is_available(model, now) && accept(i))?
            }
            Rotation::FillFirst => {
                (0..len).find(|&i| self.slots[i].is_available(model, now) && accept(i))?
            }
            Rotation::LeastUsed => {
                let start = self.next % len;
                let mut best: Option<(usize, u64)> = None;
                for o in 0..len {
                    let i = (start + o) % len;
                    if self.slots[i].is_available(model, now) && accept(i) {
                        let u = self.slots[i].uses;
                        if best.is_none_or(|(_, best_u)| u < best_u) {
                            best = Some((i, u));
                        }
                    }
                }
                best?.0
            }
            Rotation::Weighted => {
                let mut eligible = Vec::new();
                let mut total_weight: i64 = 0;
                for (i, slot) in self.slots.iter_mut().enumerate() {
                    if slot.is_available(model, now) && accept(i) {
                        let w = slot.weight.max(1) as i64;
                        slot.current_weight += w;
                        total_weight += w;
                        eligible.push(i);
                    }
                }
                let best_idx = eligible
                    .into_iter()
                    .max_by_key(|&i| self.slots[i].current_weight)?;
                self.slots[best_idx].current_weight -= total_weight;
                best_idx
            }
        };

        self.next = (found + 1) % len;
        let slot = &mut self.slots[found];
        slot.uses = slot.uses.saturating_add(1);
        if slot.rpm_limit > 0 {
            slot.req_window.push_back(now);
        }
        Some(found)
    }

    pub fn record_tokens(&mut self, index: usize, now: Instant, tokens: u64) {
        if tokens == 0 {
            return;
        }
        if let Some(s) = self.slots.get_mut(index) {
            if s.tpm_limit > 0 {
                s.evict_expired(now);
                s.tok_window.push_back((now, tokens));
                s.tok_window_sum = s.tok_window_sum.saturating_add(tokens);
            }
        }
    }

    pub fn cooldown(&mut self, index: usize, now: Instant, wait: Duration) {
        if let Some(s) = self.slots.get_mut(index) {
            s.cooldown_until = now.checked_add(wait);
        }
    }

    pub fn cooldown_model(&mut self, index: usize, model: &str, now: Instant, wait: Duration) {
        if model.is_empty() {
            self.cooldown(index, now, wait);
            return;
        }
        if let Some(s) = self.slots.get_mut(index) {
            if let Some(until) = now.checked_add(wait) {
                s.model_cooldowns.insert(model.to_string(), until);
            }
        }
    }

    pub fn clear_cooldown(&mut self, index: usize) {
        if let Some(s) = self.slots.get_mut(index) {
            s.cooldown_until = None;
            s.model_cooldowns.clear();
        }
    }

    pub fn cooldown_remaining(&self, index: usize, now: Instant) -> Option<Duration> {
        let s = self.slots.get(index)?;
        let global_until = s.cooldown_until.filter(|&u| u > now);
        let model_until = s
            .model_cooldowns
            .values()
            .copied()
            .filter(|&u| u > now)
            .max();
        match (global_until, model_until) {
            (Some(a), Some(b)) => Some(a.max(b).duration_since(now)),
            (Some(a), None) => Some(a.duration_since(now)),
            (None, Some(b)) => Some(b.duration_since(now)),
            (None, None) => None,
        }
    }

    pub fn disable(&mut self, index: usize) {
        if let Some(s) = self.slots.get_mut(index) {
            s.disabled = true;
        }
    }

    pub fn enable(&mut self, index: usize) {
        if let Some(s) = self.slots.get_mut(index) {
            s.disabled = false;
            s.cooldown_until = None;
            s.model_cooldowns.clear();
        }
    }

    pub fn is_disabled(&self, index: usize) -> bool {
        self.slots.get(index).is_some_and(|s| s.disabled)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn parses_dedupes_and_redacts() {
        let p = parse_bulk("# c\nsk-a\n\nwork, sk-b\nsk-a\nbad key\n");
        assert_eq!(p.keys.len(), 2);
        assert_eq!(p.keys[1].label, "work");
        assert_eq!(p.duplicates, vec![5]);
        assert_eq!(p.invalid, vec![6]);
        assert!(!format!("{p:?}").contains("sk-a"));
    }

    #[test]
    fn handles_500_keys() {
        let input: String = (0..500).map(|i| format!("sk-{i}\n")).collect();
        assert_eq!(parse_bulk(&input).keys.len(), 500);
    }

    #[test]
    fn rotates_and_skips_unavailable_keys() {
        let now = Instant::now();
        let mut pool = KeyPool::new(3, Rotation::RoundRobin);
        assert_eq!(pool.pick(now), Some(0));
        pool.cooldown(1, now, Duration::from_secs(60));
        assert_eq!(pool.pick(now), Some(2));
        pool.disable(0);
        assert_eq!(pool.pick(now), Some(2));
        pool.disable(2);
        assert_eq!(pool.pick(now), None);
        assert_eq!(pool.pick(now + Duration::from_secs(61)), Some(1));
    }

    #[test]
    fn empty_pool_returns_none() {
        assert_eq!(
            KeyPool::new(0, Rotation::FillFirst).pick(Instant::now()),
            None
        );
    }

    #[test]
    fn mask_last4_never_exposes_short_or_full_keys() {
        assert_eq!(mask_last4("sk-a"), "****");
        assert_eq!(mask_last4("sk-123"), "**23");
        assert_eq!(mask_last4("sk-proj-abcdef9876"), "9876");
    }

    #[test]
    fn weighted_and_least_used_strategies() {
        let now = Instant::now();
        let limits = [
            SlotLimits {
                weight: 3,
                ..SlotLimits::default()
            },
            SlotLimits {
                weight: 1,
                ..SlotLimits::default()
            },
        ];
        let mut weighted = KeyPool::with_limits(&limits, Rotation::Weighted);
        let mut counts = [0usize; 2];
        for _ in 0..8 {
            counts[weighted.pick(now).unwrap()] += 1;
        }
        assert_eq!(counts, [6, 2]);

        let mut least = KeyPool::new(3, Rotation::LeastUsed);
        assert_eq!(least.pick(now), Some(0));
        assert_eq!(least.pick(now), Some(1));

        assert_eq!(least.pick(now), Some(2));

        assert_eq!(least.pick(now), Some(0));
    }

    #[test]
    fn per_key_rpm_tpm_and_per_model_cooldown() {
        let now = Instant::now();
        let limits = [
            SlotLimits {
                weight: 1,
                rpm_limit: 2,
                tpm_limit: 100,
            },
            SlotLimits {
                weight: 1,
                rpm_limit: 0,
                tpm_limit: 0,
            },
        ];
        let mut pool = KeyPool::with_limits(&limits, Rotation::FillFirst);

        assert_eq!(pool.pick(now), Some(0));
        assert_eq!(pool.pick(now), Some(0));
        assert_eq!(pool.pick(now), Some(1));

        let t1 = now + Duration::from_secs(61);
        assert_eq!(pool.pick(t1), Some(0));
        pool.record_tokens(0, t1, 120);

        assert_eq!(pool.pick(t1), Some(1));

        let t2 = t1 + Duration::from_secs(61);
        pool.cooldown_model(0, "gpt-4o", t2, Duration::from_secs(30));

        assert_eq!(pool.pick_for_model("gpt-4o", t2, |_| true), Some(1));

        assert_eq!(pool.pick_for_model("gpt-4o-mini", t2, |_| true), Some(0));
    }

    #[test]
    fn f39_bulk_parser_handles_commas_in_secrets_and_enforces_limits() {
        // 1. Secret with comma must not be silently split into label="sk-part1" and secret="part2"
        let p = parse_bulk(
            "sk-part1,part2\n\"raw,secret,1\"\nprod, \"quoted,secret,2\"\nteam\ttab,secret,3\n",
        );
        assert!(
            p.invalid.is_empty(),
            "expected no invalid lines, got {:?}",
            p.invalid
        );
        assert_eq!(p.keys.len(), 4);
        assert_eq!(p.keys[0].secret, "sk-part1,part2");
        assert_eq!(p.keys[0].label, "key-1");
        assert_eq!(p.keys[1].secret, "raw,secret,1");
        assert_eq!(p.keys[2].label, "prod");
        assert_eq!(p.keys[2].secret, "quoted,secret,2");
        assert_eq!(p.keys[3].label, "team");
        assert_eq!(p.keys[3].secret, "tab,secret,3");

        // 2. Enforce row count limit (> MAX_BULK_IMPORT_LINES)
        let too_many_rows: String = (0..=MAX_BULK_IMPORT_LINES)
            .map(|i| format!("sk-row-{i}\n"))
            .collect();
        let err_rows = parse_bulk_checked(&too_many_rows).unwrap_err();
        assert_eq!(err_rows.status, http::StatusCode::BAD_REQUEST);

        // 3. Enforce byte size limit (> MAX_BULK_IMPORT_BYTES)
        let too_large = "a".repeat(MAX_BULK_IMPORT_BYTES + 1);
        let err_size = parse_bulk_checked(&too_large).unwrap_err();
        assert_eq!(err_size.status, http::StatusCode::BAD_REQUEST);
    }
}
