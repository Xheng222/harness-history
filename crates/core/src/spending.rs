//! Tokens split by everything that decides about their price.

use serde::Deserialize;
use serde::Serialize;

use crate::Usage;

/// Lengths of a prompt from which on some model is more expensive, in tokens.
const LONG: [u64; 7] = [32_000, 100_000, 128_000, 200_000, 256_000, 272_000, 512_000];

/// What one request to a model used.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Request {
    /// Name of the model as the harness wrote it, or empty when it is unknown.
    pub model: String,
    /// Answered faster for a higher price.
    pub fast: bool,
    pub usage: Usage,
    /// The part of `usage.cache_write` that is kept for an hour.
    pub hour_write: u64,
}

/// Requests with the same price for each kind of token.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Share {
    #[serde(flatten)]
    pub sum: Request,
    /// The prompt of every request was longer than this.
    pub above: u64,
}

/// What a thread used.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Spending(Vec<Share>);

impl Spending {
    pub fn add(&mut self, request: Request) {
        let Usage {
            input,
            cache_read,
            cache_write,
            ..
        } = request.usage;
        if request.usage == Usage::default() {
            return;
        }
        let prompt = input + cache_read + cache_write;
        let longest = LONG.iter().rev().find(|&&length| prompt > length);
        let above = longest.copied().unwrap_or_default();
        let same = self.0.iter_mut().find(|share| {
            share.above == above
                && share.sum.fast == request.fast
                && share.sum.model == request.model
        });
        match same {
            Some(share) => {
                share.sum.usage += request.usage;
                share.sum.hour_write += request.hour_write;
            }
            None => self.0.push(Share {
                sum: request,
                above,
            }),
        }
    }

    pub fn total(&self) -> Usage {
        let mut total = Usage::default();
        for share in &self.0 {
            total += share.sum.usage;
        }
        total
    }

    pub fn shares(&self) -> &[Share] {
        &self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_requests_with_different_prices_apart() {
        let request = |model: &str, input, fast| Request {
            model: model.into(),
            fast,
            usage: Usage {
                input,
                cache_write: 10,
                output: 1,
                ..Usage::default()
            },
            hour_write: 4,
        };
        let mut spending = Spending::default();
        for request in [
            request("small", 50, false),
            request("small", 60, false),
            request("small", 99_990, false),
            request("small", 99_991, false),
            request("small", 50, true),
            request("large", 50, false),
            Request::default(),
        ] {
            spending.add(request);
        }
        let shares: Vec<_> = spending
            .shares()
            .iter()
            .map(|share| (&*share.sum.model, share.sum.fast, share.above))
            .collect();
        assert_eq!(
            shares,
            [
                ("small", false, 0),
                ("small", false, 32_000),
                ("small", false, 100_000),
                ("small", true, 0),
                ("large", false, 0),
            ]
        );
        let first = &spending.shares()[0].sum;
        assert_eq!((first.usage.input, first.hour_write), (110, 8));
        assert_eq!(spending.total().output, 6);
        let json = serde_json::to_string(&spending).unwrap();
        assert_eq!(serde_json::from_str::<Spending>(&json).unwrap(), spending);
    }
}
