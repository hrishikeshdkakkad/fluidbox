use serde::{Deserialize, Serialize};

/// Token usage for one model response (cache-aware, dialect-neutral).
/// `input_tokens` counts UNCACHED input only; cached reads ride
/// `cache_read_tokens` (both dialects normalize to this split).
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct UsageDelta {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
}

impl UsageDelta {
    pub fn total_tokens(&self) -> u64 {
        self.input_tokens + self.output_tokens + self.cache_read_tokens + self.cache_write_tokens
    }
}

/// Per-MTok USD prices, one rate per token category. Primary cost numbers
/// come from the facade tee (this table); the LiteLLM callback remains a
/// stub. OpenAI rates are best-effort estimates pinned here so the cost
/// budget is never blind for a known family; correct them as list prices
/// move.
#[derive(Debug, Clone, Copy)]
pub struct ModelPrice {
    pub input_per_mtok: f64,
    pub cached_input_per_mtok: f64,
    pub output_per_mtok: f64,
    pub cache_write_per_mtok: f64,
}

pub fn price_for(model: &str) -> Option<ModelPrice> {
    let m = model.to_ascii_lowercase();
    // Anthropic: cache read = 0.1× input; 5-minute cache write = 1.25× input.
    let anthropic = |input: f64, output: f64| ModelPrice {
        input_per_mtok: input,
        cached_input_per_mtok: input * 0.1,
        output_per_mtok: output,
        cache_write_per_mtok: input * 1.25,
    };
    // OpenAI: cached input = 0.1× input; no cache-write charge.
    let openai = |input: f64, output: f64| ModelPrice {
        input_per_mtok: input,
        cached_input_per_mtok: input * 0.1,
        output_per_mtok: output,
        cache_write_per_mtok: 0.0,
    };
    // Standard USD per million tokens. Match these models and dated snapshots
    // before applying the approximate family fallbacks for other models.
    // https://platform.claude.com/docs/en/about-claude/pricing
    // https://developers.openai.com/api/docs/pricing (short-context rates)
    let id = m.rsplit('/').next().unwrap_or(&m);
    let matches = |name: &str| {
        id == name
            || id.strip_prefix(name).is_some_and(|suffix| {
                suffix.starts_with('-') && suffix.as_bytes().get(1).is_some_and(u8::is_ascii_digit)
            })
    };
    if matches("claude-sonnet-4-6") || matches("claude-sonnet-4.6") {
        return Some(anthropic(3.0, 15.0));
    }
    // Fireworks: standard serverless rates, no cache-write charge. Exact ids
    // only: its fast, US and dated variants have other prices.
    // https://docs.fireworks.ai/serverless/pricing
    for (name, input, cached, output) in [
        ("glm-5p3-flash", 0.15, 0.03, 0.5),
        ("deepseek-v4p1-flash", 0.3, 0.006, 1.2),
        ("kimi-k3p1-pro", 2.0, 0.2, 10.0),
    ] {
        if m.strip_prefix("accounts/fireworks/models/") == Some(name) {
            return Some(ModelPrice {
                input_per_mtok: input,
                cached_input_per_mtok: cached,
                output_per_mtok: output,
                cache_write_per_mtok: 0.0,
            });
        }
    }
    for (name, input, output) in [
        ("gpt-5.4-mini", 0.75, 4.5),
        ("gpt-5.4", 2.5, 15.0),
        ("gpt-5.5", 5.0, 30.0),
        ("gpt-5.6-sol", 5.0, 30.0),
        ("gpt-5.6-terra", 2.0, 12.0),
        ("gpt-5.6-luna", 0.2, 1.2),
    ] {
        if matches(name) {
            return Some(openai(input, output));
        }
    }
    let p = if m.contains("opus-4") {
        anthropic(5.0, 25.0)
    } else if m.contains("sonnet-5") || m.contains("sonnet-4") {
        anthropic(2.0, 10.0)
    } else if m.contains("haiku-4") {
        anthropic(1.0, 5.0)
    } else if id.starts_with("gpt-5") && id.contains("mini") {
        openai(0.75, 4.5)
    } else if id.starts_with("gpt-5") {
        // Charge an unrecognized variant the highest listed gpt-5 rate, so
        // the cost budget stops a run early rather than late.
        openai(5.0, 30.0)
    } else {
        return None;
    };
    Some(p)
}

pub fn estimate_cost_usd(model: &str, u: &UsageDelta) -> Option<f64> {
    let p = price_for(model)?;
    let mtok = 1_000_000.0;
    Some(
        u.input_tokens as f64 / mtok * p.input_per_mtok
            + u.output_tokens as f64 / mtok * p.output_per_mtok
            + u.cache_read_tokens as f64 / mtok * p.cached_input_per_mtok
            + u.cache_write_tokens as f64 / mtok * p.cache_write_per_mtok,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn haiku_cost_math() {
        let u = UsageDelta {
            input_tokens: 1_000_000,
            output_tokens: 200_000,
            cache_read_tokens: 500_000,
            cache_write_tokens: 100_000,
        };
        let c = estimate_cost_usd("claude-haiku-4-5-20251001", &u).unwrap();
        // 1.0 + 0.2*5 + 0.5*0.1 + 0.1*1.25 = 1 + 1 + 0.05 + 0.125
        assert!((c - 2.175).abs() < 1e-9);
    }

    #[test]
    fn gpt_mini_cost_math_no_cache_write_charge() {
        let u = UsageDelta {
            input_tokens: 1_000_000,
            output_tokens: 500_000,
            cache_read_tokens: 2_000_000,
            cache_write_tokens: 1_000_000, // never charged on OpenAI
        };
        let c = estimate_cost_usd("gpt-5.4-mini", &u).unwrap();
        // 0.75 + 0.5*4.5 + 2.0*0.075 + 0
        assert!((c - 3.15).abs() < 1e-9);
        assert_eq!(
            estimate_cost_usd("openai/gpt-5.4-mini-2026-03-17", &u),
            Some(c)
        );
    }

    #[test]
    fn sonnet_46_includes_both_cache_prices() {
        let u = UsageDelta {
            input_tokens: 1_000_000,
            output_tokens: 500_000,
            cache_read_tokens: 2_000_000,
            cache_write_tokens: 1_000_000,
        };
        for name in ["claude-sonnet-4-6", "anthropic/claude-sonnet-4-6-20260217"] {
            let cost = estimate_cost_usd(name, &u).unwrap();
            assert!((cost - 14.85).abs() < 1e-9);
        }
    }

    #[test]
    fn gpt_big_tier_and_family_fallbacks() {
        assert!(price_for("gpt-5.4-mini").is_some());
        assert!(price_for("gpt-5.4").is_some());
        assert!(price_for("gpt-5.6-sol").is_some());
        let mini = price_for("gpt-5.4-mini").unwrap();
        let big = price_for("gpt-5.6-sol").unwrap();
        assert!(mini.input_per_mtok < big.input_per_mtok);
    }

    #[test]
    fn fireworks_models_have_their_own_cached_price() {
        let u = UsageDelta {
            input_tokens: 1_000_000,
            output_tokens: 1_000_000,
            cache_read_tokens: 1_000_000,
            cache_write_tokens: 0,
        };
        for (name, expected) in [
            ("glm-5p3-flash", 0.68),
            ("deepseek-v4p1-flash", 1.506),
            ("kimi-k3p1-pro", 12.2),
        ] {
            let id = format!("accounts/fireworks/models/{name}");
            assert!((estimate_cost_usd(&id, &u).unwrap() - expected).abs() < 1e-9);
        }
        // A differently priced variant must not borrow a cheaper price.
        assert!(price_for("accounts/fireworks/models/deepseek-v4p1-flash-1017-us").is_none());
    }

    #[test]
    fn unknown_model_returns_none() {
        assert!(price_for("gpt-4o").is_none());
        assert!(price_for("mystery-model").is_none());
    }
}
