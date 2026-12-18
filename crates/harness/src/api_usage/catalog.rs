use flate2::read::GzDecoder;
use serde::de::{DeserializeSeed, Deserializer, IgnoredAny, MapAccess, Visitor};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::io::{self, BufReader, Read};

pub const DEFAULT_URL: &str = "https://models.dev/api.json";
pub const MAX_WIRE_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_DECOMPRESSED_BYTES: u64 = 32 * 1024 * 1024;
pub const MAX_MODELS: usize = 2_000;
const MAX_MODEL_ID_LEN: usize = 128;
const MAX_USD_PER_MILLION: f64 = 1_000_000.0;

/// Direct / first-party providers in precedence order (earlier index wins when
/// two providers list the same normalized model ID).
const PROVIDERS: &[&str] = &[
    "openai",
    "anthropic",
    "google",
    "xai",
    "meta",
    "deepseek",
    "mistral",
    "moonshotai",
    "zai",
    "zhipuai",
    "minimax",
    "alibaba",
    "cohere",
    "perplexity",
    "inception",
    "stepfun",
    "groq",
    "cerebras",
];

fn provider_rank(provider: &str) -> Option<usize> {
    PROVIDERS.iter().position(|candidate| *candidate == provider)
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct RateTier {
    /// Applies when `prompt_tokens > min_prompt_tokens`.
    pub min_prompt_tokens: u64,
    pub input_nanos: u64,
    pub cache_read_nanos: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write_nanos: Option<u64>,
    pub output_nanos: u64,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ModelRate {
    pub input_nanos: u64,
    pub cache_read_nanos: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write_nanos: Option<u64>,
    pub output_nanos: u64,
    /// Context-size pricing tiers sorted ascending by `min_prompt_tokens`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub context_tiers: Vec<RateTier>,
}

impl ModelRate {
    /// Returns `(input, cache_read, cache_write, output)` in nanodollars/token.
    pub(crate) fn rates_for(&self, prompt_tokens: u64) -> (u64, u64, Option<u64>, u64) {
        if let Some(tier) = self
            .context_tiers
            .iter()
            .rev()
            .find(|tier| prompt_tokens > tier.min_prompt_tokens)
        {
            return (
                tier.input_nanos,
                tier.cache_read_nanos,
                tier.cache_write_nanos,
                tier.output_nanos,
            );
        }
        (
            self.input_nanos,
            self.cache_read_nanos,
            self.cache_write_nanos,
            self.output_nanos,
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FetchOutcome {
    NotModified {
        etag: Option<String>,
    },
    Updated {
        etag: Option<String>,
        rates: BTreeMap<String, ModelRate>,
    },
}

pub async fn fetch_models_dev(
    client: &reqwest::Client,
    url: &str,
    etag: Option<&str>,
) -> Result<FetchOutcome, String> {
    let mut request = client
        .get(url)
        .header(reqwest::header::ACCEPT, "application/json")
        .header(reqwest::header::ACCEPT_ENCODING, "gzip");
    if let Some(etag) = etag {
        request = request.header(reqwest::header::IF_NONE_MATCH, etag);
    }
    let mut response = request.send().await.map_err(|e| e.to_string())?;
    let resp_etag = response
        .headers()
        .get(reqwest::header::ETAG)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let status = response.status();
    if status == reqwest::StatusCode::NOT_MODIFIED {
        return Ok(FetchOutcome::NotModified { etag: resp_etag });
    }
    if !status.is_success() {
        return Err(format!("HTTP {status}"));
    }
    if response
        .content_length()
        .is_some_and(|len| len > MAX_WIRE_BYTES as u64)
    {
        return Err(format!("catalog exceeds {MAX_WIRE_BYTES}-byte limit"));
    }
    let gzip_header = response
        .headers()
        .get(reqwest::header::CONTENT_ENCODING)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|enc| {
            enc.split(',')
                .any(|part| part.trim().eq_ignore_ascii_case("gzip"))
        });

    let mut wire = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|e| e.to_string())? {
        if wire.len().saturating_add(chunk.len()) > MAX_WIRE_BYTES {
            return Err(format!("catalog exceeds {MAX_WIRE_BYTES}-byte limit"));
        }
        wire.extend_from_slice(&chunk);
    }

    let is_gzip = gzip_header || wire.starts_with(&[0x1f, 0x8b]);
    let rates = tokio::task::spawn_blocking(move || parse_models_dev_bytes(&wire, is_gzip))
        .await
        .map_err(|e| format!("catalog parse task failed: {e}"))??;
    if rates.is_empty() {
        return Err("catalog contained no priced models".into());
    }
    Ok(FetchOutcome::Updated {
        etag: resp_etag,
        rates,
    })
}

pub fn parse_models_dev_bytes(
    bytes: &[u8],
    gzip: bool,
) -> Result<BTreeMap<String, ModelRate>, String> {
    if gzip {
        let reader = CappedReader::new(GzDecoder::new(bytes), MAX_DECOMPRESSED_BYTES);
        parse_models_dev_reader(BufReader::with_capacity(64 * 1024, reader))
    } else {
        if bytes.len() as u64 > MAX_DECOMPRESSED_BYTES {
            return Err("catalog exceeds decompressed size limit".into());
        }
        parse_models_dev_reader(bytes)
    }
}

pub fn parse_models_dev_reader<R: Read>(reader: R) -> Result<BTreeMap<String, ModelRate>, String> {
    let mut deserializer = serde_json::Deserializer::from_reader(reader);
    let ranked = CatalogSeed
        .deserialize(&mut deserializer)
        .map_err(|e| format!("failed to parse models.dev catalog: {e}"))?;
    let mut out = BTreeMap::new();
    for (id, (_, rate)) in ranked {
        out.insert(id, rate);
    }
    Ok(out)
}

struct CappedReader<R> {
    inner: R,
    remaining: u64,
}

impl<R> CappedReader<R> {
    fn new(inner: R, limit: u64) -> Self {
        Self {
            inner,
            remaining: limit,
        }
    }
}

impl<R: Read> Read for CappedReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        if self.remaining == 0 {
            let mut probe = [0u8; 1];
            if self.inner.read(&mut probe)? > 0 {
                return Err(io::Error::new(
                    io::ErrorKind::FileTooLarge,
                    "catalog exceeds decompressed size limit",
                ));
            }
            return Ok(0);
        }
        let max_read = (buf.len() as u64).min(self.remaining) as usize;
        let n = self.inner.read(&mut buf[..max_read])?;
        self.remaining = self.remaining.saturating_sub(n as u64);
        Ok(n)
    }
}

/// Precedence key: lower is better.
/// `(provider_rank, is_slashed_reseller_id, is_variant_suffix_id)`
type Rank = (usize, bool, bool);
type RankedRates = HashMap<String, (Rank, ModelRate)>;

struct CatalogSeed;

impl<'de> DeserializeSeed<'de> for CatalogSeed {
    type Value = RankedRates;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_map(self)
    }
}

impl<'de> Visitor<'de> for CatalogSeed {
    type Value = RankedRates;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a models.dev catalog object")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut rates = RankedRates::new();
        while let Some(rank) = map.next_key_seed(ProviderKeySeed)? {
            match rank {
                Some(rank) => {
                    map.next_value_seed(ProviderBodySeed {
                        rank,
                        rates: &mut rates,
                    })?;
                }
                None => {
                    map.next_value::<IgnoredAny>()?;
                }
            }
        }
        Ok(rates)
    }
}

struct ProviderKeySeed;

impl<'de> DeserializeSeed<'de> for ProviderKeySeed {
    type Value = Option<usize>;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_str(self)
    }
}

impl<'de> Visitor<'de> for ProviderKeySeed {
    type Value = Option<usize>;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a provider key")
    }

    fn visit_str<E>(self, key: &str) -> Result<Self::Value, E> {
        Ok(provider_rank(key))
    }
}

struct ProviderBodySeed<'a> {
    rank: usize,
    rates: &'a mut RankedRates,
}

impl<'de> DeserializeSeed<'de> for ProviderBodySeed<'_> {
    type Value = ();

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for ProviderBodySeed<'_> {
    type Value = ();

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a models.dev provider object")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        while let Some(is_models) = map.next_key_seed(IsFieldSeed("models"))? {
            if is_models {
                map.next_value_seed(ModelsMapSeed {
                    rank: self.rank,
                    rates: self.rates,
                })?;
            } else {
                map.next_value::<IgnoredAny>()?;
            }
        }
        Ok(())
    }

    fn visit_unit<E>(self) -> Result<Self::Value, E> {
        Ok(())
    }
}

struct IsFieldSeed(&'static str);

impl<'de> DeserializeSeed<'de> for IsFieldSeed {
    type Value = bool;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_str(self)
    }
}

impl<'de> Visitor<'de> for IsFieldSeed {
    type Value = bool;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a field name")
    }

    fn visit_str<E>(self, key: &str) -> Result<Self::Value, E> {
        Ok(key == self.0)
    }
}

struct ModelsMapSeed<'a> {
    rank: usize,
    rates: &'a mut RankedRates,
}

impl<'de> DeserializeSeed<'de> for ModelsMapSeed<'_> {
    type Value = ();

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for ModelsMapSeed<'_> {
    type Value = ();

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a provider models map")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        while let Some(raw_id) = map.next_key::<String>()? {
            let cost = map.next_value_seed(ModelCostSeed)?;
            let Some(cost_val) = cost else {
                continue;
            };
            if raw_id.is_empty() || raw_id.len() > MAX_MODEL_ID_LEN || raw_id.contains(':') {
                continue;
            }
            let Some(rate) = parse_cost_value(&cost_val) else {
                continue;
            };
            let raw_lower = raw_id.trim().to_ascii_lowercase();
            let normalized = super::normalize_model_name(&raw_lower);
            if normalized.is_empty() {
                continue;
            }
            let is_slashed = raw_lower.contains('/');
            let base = raw_lower.rsplit('/').next().unwrap_or_default();
            let is_variant = base != normalized;
            let candidate_rank: Rank = (self.rank, is_slashed, is_variant);

            if let Some((existing_rank, existing_rate)) = self.rates.get_mut(&normalized) {
                if candidate_rank < *existing_rank {
                    *existing_rank = candidate_rank;
                    *existing_rate = rate;
                }
            } else if self.rates.len() < MAX_MODELS {
                self.rates.insert(normalized, (candidate_rank, rate));
            }
        }
        Ok(())
    }

    fn visit_unit<E>(self) -> Result<Self::Value, E> {
        Ok(())
    }
}

struct ModelCostSeed;

impl<'de> DeserializeSeed<'de> for ModelCostSeed {
    type Value = Option<Value>;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for ModelCostSeed {
    type Value = Option<Value>;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a model object")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut cost = None;
        while let Some(is_cost) = map.next_key_seed(IsFieldSeed("cost"))? {
            if is_cost {
                cost = Some(map.next_value::<Value>()?);
            } else {
                map.next_value::<IgnoredAny>()?;
            }
        }
        Ok(cost)
    }

    fn visit_unit<E>(self) -> Result<Self::Value, E> {
        Ok(None)
    }
}

fn usd_per_million_to_nanos(value: Option<&Value>) -> Option<u64> {
    let usd = value?.as_f64()?;
    if !usd.is_finite() || usd < 0.0 || usd > MAX_USD_PER_MILLION {
        return None;
    }
    Some((usd * 1_000.0).round() as u64)
}

fn parse_cost_value(val: &Value) -> Option<ModelRate> {
    let obj = val.as_object()?;
    let input_nanos = usd_per_million_to_nanos(obj.get("input"))?;
    let output_nanos = usd_per_million_to_nanos(obj.get("output"))?;
    if input_nanos == 0 && output_nanos == 0 {
        return None;
    }
    let cache_read_nanos = match obj.get("cache_read") {
        Some(v) if !v.is_null() => usd_per_million_to_nanos(Some(v))?,
        _ => input_nanos,
    };
    let cache_write_nanos = match obj.get("cache_write") {
        Some(v) if !v.is_null() => Some(usd_per_million_to_nanos(Some(v))?),
        _ => None,
    };

    let mut context_tiers = Vec::new();
    if let Some(tiers) = obj.get("tiers").and_then(Value::as_array) {
        for raw_tier in tiers {
            let Some(tier_obj) = raw_tier.as_object() else {
                continue;
            };
            let Some(meta) = tier_obj.get("tier").and_then(Value::as_object) else {
                continue;
            };
            if meta.get("type").and_then(Value::as_str) != Some("context") {
                continue;
            }
            let Some(min_prompt_tokens) = meta.get("size").and_then(Value::as_u64).filter(|n| *n > 0)
            else {
                continue;
            };
            let Some(tier_input) = usd_per_million_to_nanos(tier_obj.get("input")) else {
                continue;
            };
            let Some(tier_output) = usd_per_million_to_nanos(tier_obj.get("output")) else {
                continue;
            };
            let tier_read = match tier_obj.get("cache_read") {
                Some(v) if !v.is_null() => match usd_per_million_to_nanos(Some(v)) {
                    Some(n) => n,
                    None => continue,
                },
                _ => tier_input,
            };
            let tier_write = match tier_obj.get("cache_write") {
                Some(v) if !v.is_null() => match usd_per_million_to_nanos(Some(v)) {
                    Some(n) => Some(n),
                    None => continue,
                },
                _ => None,
            };
            context_tiers.push(RateTier {
                min_prompt_tokens,
                input_nanos: tier_input,
                cache_read_nanos: tier_read,
                cache_write_nanos: tier_write,
                output_nanos: tier_output,
            });
        }
    }

    if context_tiers.is_empty()
        && let Some(over) = obj.get("context_over_200k").and_then(Value::as_object)
        && let (Some(tier_input), Some(tier_output)) = (
            usd_per_million_to_nanos(over.get("input")),
            usd_per_million_to_nanos(over.get("output")),
        )
    {
        let tier_read = match over.get("cache_read") {
            Some(v) if !v.is_null() => usd_per_million_to_nanos(Some(v)).unwrap_or(tier_input),
            _ => tier_input,
        };
        let tier_write = match over.get("cache_write") {
            Some(v) if !v.is_null() => usd_per_million_to_nanos(Some(v)),
            _ => None,
        };
        context_tiers.push(RateTier {
            min_prompt_tokens: 200_000,
            input_nanos: tier_input,
            cache_read_nanos: tier_read,
            cache_write_nanos: tier_write,
            output_nanos: tier_output,
        });
    }

    context_tiers.sort_by_key(|tier| tier.min_prompt_tokens);
    context_tiers.dedup_by_key(|tier| tier.min_prompt_tokens);

    Some(ModelRate {
        input_nanos,
        cache_read_nanos,
        cache_write_nanos,
        output_nanos,
        context_tiers,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::{Compression, write::GzEncoder};
    use std::io::Write;

    #[test]
    fn parses_providers_with_precedence_tiers_and_skips_resellers() {
        let json = r#"{
            "databricks": {
                "models": {
                    "gemini-helium": { "cost": { "input": 99.0, "output": 199.0 } },
                    "reseller-only": { "cost": { "input": 10.0, "output": 20.0 } }
                }
            },
            "alibaba": {
                "models": {
                    "kimi/kimi-k3": { "cost": { "input": 9.0, "output": 45.0 } }
                }
            },
            "moonshotai": {
                "models": {
                    "kimi-k3": { "cost": { "input": 3.0, "output": 15.0, "cache_read": 0.3 } }
                }
            },
            "google": {
                "models": {
                    "gemini-helium": {
                        "name": "Gemini Helium",
                        "cost": { "input": 1.5, "output": 7.5, "cache_read": 0.075 }
                    },
                    "gemma-free": {
                        "cost": { "input": 0, "output": 0 }
                    },
                    "gemini-bad": {
                        "cost": "not-an-object"
                    },
                    "gemini-helium:batch": {
                        "cost": { "input": 0.75, "output": 3.75 }
                    }
                }
            },
            "xai": {
                "models": {
                    "grok-4.7": {
                        "cost": {
                            "input": 2,
                            "output": 6,
                            "cache_read": 0.5,
                            "tiers": [
                                {
                                    "input": 4,
                                    "output": 12,
                                    "cache_read": 1,
                                    "tier": { "type": "context", "size": 200000 }
                                }
                            ]
                        }
                    }
                }
            },
            "anthropic": {
                "models": {
                    "claude-haiku-4-5-20251001": {
                        "cost": { "input": 2, "output": 10, "cache_read": 0.2, "cache_write": 2.5 }
                    },
                    "claude-haiku-4-5": {
                        "cost": { "input": 1, "output": 5, "cache_read": 0.1, "cache_write": 1.25 }
                    }
                }
            }
        }"#;

        let rates = parse_models_dev_bytes(json.as_bytes(), false).unwrap();
        assert!(!rates.contains_key("reseller-only"));
        assert!(!rates.contains_key("gemma-free"));
        assert!(!rates.contains_key("gemini-bad"));
        assert!(!rates.contains_key("gemini-helium:batch"));

        // moonshotai native beats alibaba's kimi/kimi-k3
        assert_eq!(rates["kimi-k3"].input_nanos, 3000);
        assert_eq!(rates["kimi-k3"].output_nanos, 15000);
        assert_eq!(rates["kimi-k3"].cache_read_nanos, 300);

        // google native wins over ignored databricks reseller
        assert_eq!(rates["gemini-helium"].input_nanos, 1500);
        assert_eq!(rates["gemini-helium"].cache_read_nanos, 75);
        assert_eq!(rates["gemini-helium"].output_nanos, 7500);
        assert_eq!(rates["gemini-helium"].cache_write_nanos, None);

        // canonical non-dated ID beats dated variant within same provider
        assert_eq!(rates["claude-haiku-4-5"].input_nanos, 1000);
        assert_eq!(rates["claude-haiku-4-5"].cache_write_nanos, Some(1250));

        // context tier parsed cleanly
        let grok = &rates["grok-4.7"];
        assert_eq!(grok.rates_for(200_000), (2000, 500, None, 6000));
        assert_eq!(grok.rates_for(200_001), (4000, 1000, None, 12000));
    }

    #[test]
    fn parses_gzipped_payload_and_context_over_200k_fallback() {
        let json = br#"{
            "meta": {
                "models": {
                    "muse-ember-1.0": {
                        "cost": {
                            "input": 0.3,
                            "output": 1.5,
                            "cache_read": 0.012,
                            "context_over_200k": {
                                "input": 0.6,
                                "output": 3.0,
                                "cache_read": 0.024
                            }
                        }
                    }
                }
            }
        }"#;
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(json).unwrap();
        let compressed = encoder.finish().unwrap();

        let rates = parse_models_dev_bytes(&compressed, true).unwrap();
        let muse = &rates["muse-ember-1.0"];
        assert_eq!(muse.rates_for(100_000), (300, 12, None, 1500));
        assert_eq!(muse.rates_for(250_000), (600, 24, None, 3000));
    }

    #[test]
    fn capped_reader_rejects_oversized_stream() {
        let data = vec![b'a'; 64];
        let mut reader = CappedReader::new(data.as_slice(), 32);
        let mut out = Vec::new();
        let err = reader.read_to_end(&mut out).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::FileTooLarge);
    }

    #[tokio::test]
    #[ignore = "hits live https://models.dev/api.json"]
    async fn live_models_dev_parses_and_supports_etag_304() {
        let client = reqwest::Client::builder()
            .https_only(true)
            .redirect(reqwest::redirect::Policy::limited(3))
            .timeout(std::time::Duration::from_secs(20))
            .user_agent("cielon-harness-test")
            .build()
            .unwrap();
        let FetchOutcome::Updated { etag, rates } =
            fetch_models_dev(&client, DEFAULT_URL, None).await.unwrap()
        else {
            panic!("expected Updated on first fetch without etag");
        };
        assert!(rates.len() >= 100, "unexpectedly few models: {}", rates.len());
        let helium = rates.get("gemini-helium").expect("gemini-helium present");
        assert_eq!(helium.input_nanos, 1500);
        assert_eq!(helium.cache_read_nanos, 75);
        assert_eq!(helium.output_nanos, 7500);
        let etag = etag.expect("models.dev returns an ETag");
        let second = fetch_models_dev(&client, DEFAULT_URL, Some(&etag))
            .await
            .unwrap();
        assert!(
            matches!(second, FetchOutcome::NotModified { .. }),
            "expected 304 Not Modified on second fetch, got {second:?}"
        );
    }
}
