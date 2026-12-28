//! Prices of models, and what threads cost by them.
//!
//! They come from a public table that the app downloads only when the user
//! wants estimates. What is in it is not trusted to be complete.

use std::collections::HashMap;
use std::path::Path;
use std::path::PathBuf;

use anyhow::ensure;
use hh_core::Context;
use hh_core::Millis;
use hh_core::Result;
use hh_core::Share;
use hh_core::Spending;
use serde::Deserialize;
use serde::Serialize;
use serde_json::Map;
use serde_json::Value;
use ts_rs::TS;

use crate::files::now;
use crate::files::read_json;
use crate::files::write_json;

/// Table of LiteLLM. It has the prices of caching for an hour and of long
/// prompts, which other tables leave out.
pub const PRICES_URL: &str =
    "https://raw.githubusercontent.com/BerriAI/litellm/main/model_prices_and_context_window.json";

/// Raised when the same table is read in another way.
const VERSION: u32 = 2;

/// A larger price or factor is a mistake in the table.
const LARGEST: f64 = 1e6;

/// Milliseconds after which prices are looked up again.
const FRESH: Millis = 24 * 60 * 60 * 1000;

/// An estimate from tokens and the prices of today.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, TS)]
#[ts(export)]
pub struct Cost {
    pub usd: f64,
    /// Some of the tokens have no known price and are missing in the sum.
    pub is_partial: bool,
}

/// A table as it was downloaded, with the tag of this version of it.
pub struct Download {
    pub etag: Option<String>,
    pub bytes: Vec<u8>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Prices {
    version: u32,
    etag: Option<String>,
    checked_at: Option<Millis>,
    models: HashMap<String, Vec<Tier>>,
    #[serde(skip)]
    file: PathBuf,
}

/// Prices for prompts longer than `above`. The first tier starts at zero.
#[derive(Clone, Serialize, Deserialize)]
struct Tier {
    above: u64,
    normal: Price,
    fast: Option<Price>,
}

/// US dollars per token.
#[derive(Clone, Copy, Serialize, Deserialize)]
struct Price {
    input: f64,
    cache_read: f64,
    cache_write: f64,
    hour_write: f64,
    output: f64,
}

impl Prices {
    pub fn open(folder: &Path) -> Self {
        let file = folder.join("prices.json");
        let kept = read_json(&file).filter(|kept: &Self| kept.version == VERSION);
        Self {
            file,
            version: VERSION,
            ..kept.unwrap_or_default()
        }
    }

    pub fn checked_at(&self) -> Option<Millis> {
        self.checked_at
    }

    pub fn etag(&self) -> Option<&str> {
        self.etag.as_deref()
    }

    pub fn is_fresh(&self) -> bool {
        self.checked_at
            .is_some_and(|at| (0..FRESH).contains(&(now() - at)))
    }

    /// The prices after a check, which found either a new table or none.
    pub fn updated(&self, download: Option<Download>) -> Result<Self> {
        let mut updated = self.clone();
        if let Some(Download { etag, bytes }) = download {
            let table: Map<String, Value> =
                serde_json::from_slice(&bytes).context("read the table of prices")?;
            let mut models: HashMap<String, Vec<Tier>> = table
                .iter()
                // Prices of other providers for the same models.
                .filter(|(name, _)| !name.contains('/'))
                .filter_map(|(name, entry)| Some((name.clone(), tiers(entry.as_object()?)?)))
                .collect();
            // Newer Gemini models are listed only under Google's `gemini/` prefix.
            for (name, entry) in &table {
                if let Some(bare) = name.strip_prefix("gemini/")
                    && !bare.contains('/')
                    && !models.contains_key(bare)
                    && let Some(parsed) = entry.as_object().and_then(tiers)
                {
                    models.insert(bare.to_owned(), parsed);
                }
            }
            updated.models = models;
            ensure!(!updated.models.is_empty(), "the table has no prices");
            updated.etag = etag;
        }
        updated.checked_at = Some(now());
        write_json(&updated.file, &updated)?;
        Ok(updated)
    }

    /// Nothing when no price is known for any of the tokens.
    pub fn cost<'a>(&self, threads: impl IntoIterator<Item = &'a Spending>) -> Option<Cost> {
        let mut usd = None;
        let mut is_partial = false;
        for share in threads.into_iter().flat_map(Spending::shares) {
            let Some(tier) = self.tier(share) else {
                is_partial = true;
                continue;
            };
            let price = if share.sum.fast {
                is_partial |= tier.fast.is_none();
                tier.fast.unwrap_or(tier.normal)
            } else {
                tier.normal
            };
            *usd.get_or_insert(0.0) += price.of(share);
        }
        usd.map(|usd| Cost { usd, is_partial })
    }

    fn tier(&self, share: &Share) -> Option<&Tier> {
        let model = &*share.sum.model;
        let tiers = self.models.get(model).or_else(|| {
            let (name, date) = model.rsplit_once('-')?;
            let is_date = date.len() == 8 && date.bytes().all(|byte| byte.is_ascii_digit());
            self.models.get(name).filter(|_| is_date)
        })?;
        tiers.iter().rev().find(|tier| tier.above <= share.above)
    }
}

impl Price {
    fn of(&self, share: &Share) -> f64 {
        let usage = share.sum.usage;
        let hour_write = share.sum.hour_write.min(usage.cache_write);
        usage.input as f64 * self.input
            + usage.cache_read as f64 * self.cache_read
            + (usage.cache_write - hour_write) as f64 * self.cache_write
            + hour_write as f64 * self.hour_write
            + usage.output as f64 * self.output
    }

    fn times(self, factor: f64) -> Self {
        Self {
            input: self.input * factor,
            cache_read: self.cache_read * factor,
            cache_write: self.cache_write * factor,
            hour_write: self.hour_write * factor,
            output: self.output * factor,
        }
    }
}

/// Prices of one model, by the length of the prompt.
fn tiers(entry: &Map<String, Value>) -> Option<Vec<Tier>> {
    let valid = |value: &Value| {
        value
            .as_f64()
            .filter(|value| (0.0..=LARGEST).contains(value))
    };
    let number = |name: &str| entry.get(name).and_then(valid);
    // What a tier does not name costs the same as in `base`.
    let price = |suffix: &str, base: Option<Price>| {
        let get = |name: &str, base: Option<f64>| number(&format!("{name}{suffix}")).or(base);
        let input = get("input_cost_per_token", base.map(|base| base.input))?;
        let cache_write = get(
            "cache_creation_input_token_cost",
            Some(base.map_or(input, |base| base.cache_write)),
        )?;
        Some(Price {
            input,
            cache_read: get(
                "cache_read_input_token_cost",
                Some(base.map_or(input, |base| base.cache_read)),
            )?,
            cache_write,
            hour_write: get(
                "cache_creation_input_token_cost_above_1hr",
                Some(base.map_or(cache_write, |base| base.hour_write)),
            )?,
            output: get("output_cost_per_token", base.map(|base| base.output))?,
        })
    };
    let factor = entry
        .get("provider_specific_entry")
        .and_then(|factors| valid(factors.get("fast")?));
    let tier = |above: u64, suffix: &str, first: Option<&Tier>| {
        let normal = price(suffix, first.map(|first| first.normal))?;
        let named = format!("{suffix}_priority");
        let fast = number(&format!("input_cost_per_token{named}"))
            .and_then(|_| price(&named, Some(normal)))
            .or(factor.map(|factor| normal.times(factor)))
            // Where only short prompts can be fast, long ones are processed as normal.
            .or(first.and_then(|first| first.fast).map(|_| normal));
        Some(Tier {
            above,
            normal,
            fast,
        })
    };

    let first = tier(0, "", None)?;
    let mut lengths: Vec<u64> = entry
        .keys()
        .filter_map(|name| {
            let length = name.strip_prefix("input_cost_per_token_above_")?;
            length.strip_suffix("k_tokens")?.parse().ok()
        })
        .collect();
    lengths.sort_unstable();
    let longer = lengths.into_iter().filter_map(|length| {
        let above = length.checked_mul(1000)?;
        tier(above, &format!("_above_{length}k_tokens"), Some(&first))
    });
    let longer: Vec<Tier> = longer.collect();
    Some([vec![first], longer].concat())
}

#[cfg(test)]
mod tests {
    use hh_core::Request;
    use hh_core::Usage;
    use serde_json::json;

    use super::*;

    fn prices(table: Value) -> (tempfile::TempDir, Prices) {
        let folder = tempfile::tempdir().unwrap();
        let download = Download {
            etag: Some("one".into()),
            bytes: serde_json::to_vec(&table).unwrap(),
        };
        let prices = Prices::open(folder.path());
        let prices = prices.updated(Some(download)).unwrap();
        (folder, prices)
    }

    fn table() -> Value {
        json!({
            "sample_spec": { "input_cost_per_token": "text", "mode": "one of" },
            "large": {
                "input_cost_per_token": 4.0, "output_cost_per_token": 20.0,
                "cache_read_input_token_cost": 0.5,
                "cache_creation_input_token_cost": 5.0,
                "cache_creation_input_token_cost_above_1hr": 8.0,
                "provider_specific_entry": { "fast": 2.0 }
            },
            "tiered": {
                "input_cost_per_token": 1.0, "output_cost_per_token": 2.0,
                "input_cost_per_token_above_272k_tokens": 3.0,
                "input_cost_per_token_priority": 10.0,
                "output_cost_per_token_priority": 20.0,
                "input_cost_per_token_above_272k_tokens_priority": 30.0
            },
            "short": {
                "input_cost_per_token": 1.0, "output_cost_per_token": 2.0,
                "input_cost_per_token_above_272k_tokens": 3.0,
                "input_cost_per_token_priority": 10.0
            },
            "broken": {
                "input_cost_per_token": 1.0, "output_cost_per_token": 2.0,
                "provider_specific_entry": { "fast": -2.0 }
            },
            "negative": { "input_cost_per_token": -1.0, "output_cost_per_token": 2.0 },
            "huge": { "input_cost_per_token": 1e300, "output_cost_per_token": 2.0 },
            "elsewhere/other": { "input_cost_per_token": 1.0, "output_cost_per_token": 1.0 },
            "gemini/gemini-4-neon": {
                "input_cost_per_token": 3.0, "output_cost_per_token": 15.0,
                "cache_read_input_token_cost": 0.15
            },
            "gemini/large": { "input_cost_per_token": 99.0, "output_cost_per_token": 99.0 },
            "gemini/nested/model": { "input_cost_per_token": 1.0, "output_cost_per_token": 1.0 }
        })
    }

    fn spent(model: &str, fast: bool, usage: Usage, hour_write: u64) -> Spending {
        let mut spending = Spending::default();
        spending.add(Request {
            model: model.into(),
            fast,
            usage,
            hour_write,
        });
        spending
    }

    fn tokens(input: u64, output: u64) -> Usage {
        Usage {
            input,
            output,
            ..Usage::default()
        }
    }

    #[test]
    fn prices_every_kind_of_token() {
        let (_folder, prices) = prices(table());
        let usage = Usage {
            input: 1,
            cache_read: 10,
            cache_write: 5,
            output: 2,
            reasoning: 1,
        };
        let usd = |spending| prices.cost([&spending]).unwrap().usd;
        // 1 × 4, 10 × 0.5, 3 × 5, 2 × 8 and 2 × 20.
        assert_eq!(usd(spent("large", false, usage, 2)), 80.0);
        assert_eq!(usd(spent("large", true, usage, 2)), 160.0);
        assert_eq!(usd(spent("large-20260401", false, usage, 2)), 80.0);
        // Without prices of their own, cached tokens cost what others cost.
        assert_eq!(usd(spent("tiered", false, usage, 2)), 20.0);
    }

    #[test]
    fn prices_long_prompts_and_priority() {
        let (_folder, prices) = prices(table());
        let usd = |input, fast| {
            let spending = spent("tiered", fast, tokens(input, 1), 0);
            prices.cost([&spending]).unwrap().usd
        };
        assert_eq!(usd(272_000, false), 272_002.0);
        assert_eq!(usd(272_001, false), 816_005.0);
        assert_eq!(usd(1, true), 30.0);
        assert_eq!(usd(272_001, true), 8_160_032.0);

        let fast = spent("short", true, tokens(272_001, 1), 0);
        let cost = prices.cost([&fast]).unwrap();
        assert_eq!((cost.usd, cost.is_partial), (816_005.0, false));
    }

    #[test]
    fn tells_what_has_no_price() {
        let (_folder, prices) = prices(table());
        let known = spent("large", false, tokens(1, 0), 0);
        let unknown = spent("elsewhere/other", false, tokens(1, 0), 0);
        let cost = |threads: &[&Spending]| {
            let cost = prices.cost(threads.iter().copied());
            cost.map(|cost| (cost.usd, cost.is_partial))
        };
        assert_eq!(cost(&[&known]), Some((4.0, false)));
        assert_eq!(cost(&[&known, &unknown]), Some((4.0, true)));
        assert_eq!(cost(&[&unknown]), None);
        // Google's `gemini/` prefix is accepted when no bare entry exists,
        // while bare entries keep precedence and nested paths are ignored.
        let neon = spent("gemini-4-neon", false, tokens(2, 1), 0);
        assert_eq!(cost(&[&neon]), Some((21.0, false)));
        let nested = spent("nested/model", false, tokens(1, 0), 0);
        assert_eq!(cost(&[&nested]), None);
        // The normal price is the least that a fast request can cost.
        let fast = spent("broken", true, tokens(1, 0), 0);
        assert_eq!(cost(&[&fast]), Some((1.0, true)));
        for model in ["negative", "huge"] {
            assert_eq!(cost(&[&spent(model, false, tokens(1, 0), 0)]), None);
        }
        assert_eq!(cost(&[]), None);
    }

    #[test]
    fn keeps_the_prices_when_a_table_is_unusable() {
        let (folder, prices) = prices(table());
        for bytes in [&b"<html>"[..], b"{}", b"[1]"] {
            let bytes = bytes.to_vec();
            assert!(
                prices
                    .updated(Some(Download { etag: None, bytes }))
                    .is_err()
            );
        }
        let kept = Prices::open(folder.path());
        assert_eq!(kept.models.len(), 5);
        assert_eq!(kept.etag(), Some("one"));
        assert!(kept.is_fresh());
        let unchanged = kept.updated(None).unwrap();
        assert_eq!(unchanged.models.len(), 5);
        assert_eq!(unchanged.etag(), Some("one"));
    }
}
