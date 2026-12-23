//! Extensible multi-provider architecture for [`crate::traits::LlmProvider`].
//!
//! All providers implement [`crate::traits::LlmProvider`] and are constructed through
//! [`build_provider`] using a normalized [`ProviderConfig`]. Adding a new native provider
//! (e.g. `anthropic.rs`, native OpenAI Responses API) only requires:
//! 1. Adding a module implementing `LlmProvider`.
//! 2. Registering its variant in [`ProviderKind`] / [`ProviderDescriptor`].
//! 3. Wiring its arm in [`build_provider`].

pub mod gemini;
pub mod openai_compat;

use std::fmt;
use std::str::FromStr;
use std::sync::Arc;

use anyhow::bail;
use serde::{Deserialize, Serialize};

use crate::provider::gemini::{GeminiConfig, GeminiProvider, DEFAULT_GEMINI_BASE_URL, DEFAULT_GEMINI_MODEL};
use crate::provider::openai_compat::{OpenAiCompatConfig, OpenAiCompatProvider};
use crate::traits::LlmProvider;

pub const DEFAULT_OPENROUTER_URL: &str = "https://openrouter.ai/api/v1";
pub const DEFAULT_OPENAI_URL: &str = "https://api.openai.com/v1";
pub const DEFAULT_ANTHROPIC_URL: &str = "https://api.anthropic.com/v1";

pub const DEFAULT_OPENROUTER_MODEL: &str = "anthropic/claude-sonnet-4";
pub const DEFAULT_OPENAI_MODEL: &str = "gpt-4o";
pub const DEFAULT_ANTHROPIC_MODEL: &str = "claude-sonnet-4-20250514";
pub const DEFAULT_CUSTOM_MODEL: &str = "llama3.2";

/// Supported (and planned) LLM provider backends.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ProviderKind {
    /// Native Google Gemini REST API (`streamGenerateContent?alt=sse`).
    Gemini,
    /// OpenAI API (currently routed via `OpenAiCompatProvider`; expandable to native Responses API).
    OpenAi,
    /// Anthropic Messages API (reserved extension seam for native `AnthropicProvider`).
    Anthropic,
    /// OpenRouter aggregator API.
    OpenRouter,
    /// Any custom OpenAI-compatible server (Ollama, vLLM, LM Studio, LiteLLM, etc.).
    OpenAiCompat,
}

/// Static metadata describing a [`ProviderKind`] for config resolution and UI display.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProviderDescriptor {
    pub kind: ProviderKind,
    pub id: &'static str,
    pub api_key_env: Option<&'static str>,
    pub default_base_url: Option<&'static str>,
    pub default_model: &'static str,
    pub implemented: bool,
}

impl ProviderKind {
    /// All known provider kinds in canonical order.
    pub const ALL: &'static [ProviderKind] = &[
        ProviderKind::Gemini,
        ProviderKind::OpenAi,
        ProviderKind::Anthropic,
        ProviderKind::OpenRouter,
        ProviderKind::OpenAiCompat,
    ];

    pub const fn descriptor(self) -> ProviderDescriptor {
        match self {
            Self::Gemini => ProviderDescriptor {
                kind: Self::Gemini,
                id: "gemini",
                api_key_env: Some("GEMINI_API_KEY"),
                default_base_url: Some(DEFAULT_GEMINI_BASE_URL),
                default_model: DEFAULT_GEMINI_MODEL,
                implemented: true,
            },
            Self::OpenAi => ProviderDescriptor {
                kind: Self::OpenAi,
                id: "openai",
                api_key_env: Some("OPENAI_API_KEY"),
                default_base_url: Some(DEFAULT_OPENAI_URL),
                default_model: DEFAULT_OPENAI_MODEL,
                implemented: true,
            },
            Self::Anthropic => ProviderDescriptor {
                kind: Self::Anthropic,
                id: "anthropic",
                api_key_env: Some("ANTHROPIC_API_KEY"),
                default_base_url: Some(DEFAULT_ANTHROPIC_URL),
                default_model: DEFAULT_ANTHROPIC_MODEL,
                implemented: false,
            },
            Self::OpenRouter => ProviderDescriptor {
                kind: Self::OpenRouter,
                id: "openrouter",
                api_key_env: Some("OPENROUTER_API_KEY"),
                default_base_url: Some(DEFAULT_OPENROUTER_URL),
                default_model: DEFAULT_OPENROUTER_MODEL,
                implemented: true,
            },
            Self::OpenAiCompat => ProviderDescriptor {
                kind: Self::OpenAiCompat,
                id: "openai-compat",
                api_key_env: None,
                default_base_url: None,
                default_model: DEFAULT_CUSTOM_MODEL,
                implemented: true,
            },
        }
    }
}

impl fmt::Display for ProviderKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.descriptor().id)
    }
}

impl FromStr for ProviderKind {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "gemini" | "google" => Ok(Self::Gemini),
            "openai" => Ok(Self::OpenAi),
            "anthropic" | "claude" => Ok(Self::Anthropic),
            "openrouter" | "open-router" => Ok(Self::OpenRouter),
            "openai-compat" | "compat" | "local" | "ollama" => Ok(Self::OpenAiCompat),
            other => Err(format!(
                "unknown provider '{other}' (expected: gemini, openai, anthropic, openrouter, openai-compat)"
            )),
        }
    }
}

/// Provider-agnostic configuration consumed by [`build_provider`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderConfig {
    pub kind: ProviderKind,
    pub api_key: Option<String>,
    pub base_url: Option<String>,
    pub extra_headers: Vec<(String, String)>,
}

impl ProviderConfig {
    pub fn gemini(api_key: impl Into<String>) -> Self {
        Self {
            kind: ProviderKind::Gemini,
            api_key: Some(api_key.into()),
            base_url: None,
            extra_headers: Vec::new(),
        }
    }

    pub fn resolved_base_url(&self) -> Option<&str> {
        self.base_url
            .as_deref()
            .or_else(|| self.kind.descriptor().default_base_url)
    }
}

/// Construct a concrete [`LlmProvider`] implementation from a [`ProviderConfig`].
pub fn build_provider(config: ProviderConfig) -> anyhow::Result<Arc<dyn LlmProvider>> {
    match config.kind {
        ProviderKind::Gemini => {
            let api_key = config.api_key.unwrap_or_default();
            let mut gemini_cfg = GeminiConfig::new(api_key);
            if let Some(base_url) = config.base_url {
                gemini_cfg.base_url = base_url;
            }
            gemini_cfg.extra_headers = config.extra_headers;
            Ok(Arc::new(GeminiProvider::new(gemini_cfg)?))
        }
        ProviderKind::OpenAi => {
            let mut compat = OpenAiCompatConfig {
                base_url: config
                    .base_url
                    .unwrap_or_else(|| DEFAULT_OPENAI_URL.to_string()),
                api_key: config.api_key,
                extra_headers: config.extra_headers,
            };
            if compat.base_url.trim().is_empty() {
                compat.base_url = DEFAULT_OPENAI_URL.to_string();
            }
            Ok(Arc::new(OpenAiCompatProvider::new(compat)?))
        }
        ProviderKind::OpenRouter => {
            let mut headers = config.extra_headers;
            if !headers
                .iter()
                .any(|(k, _)| k.eq_ignore_ascii_case("X-Title"))
            {
                headers.push(("X-Title".to_string(), "jj-harness".to_string()));
            }
            let compat = OpenAiCompatConfig {
                base_url: config
                    .base_url
                    .unwrap_or_else(|| DEFAULT_OPENROUTER_URL.to_string()),
                api_key: config.api_key,
                extra_headers: headers,
            };
            Ok(Arc::new(OpenAiCompatProvider::new(compat)?))
        }
        ProviderKind::OpenAiCompat => {
            let Some(base_url) = config.base_url.filter(|u| !u.trim().is_empty()) else {
                bail!("openai-compat provider requires --base-url (e.g. http://localhost:11434/v1)");
            };
            let compat = OpenAiCompatConfig {
                base_url,
                api_key: config.api_key,
                extra_headers: config.extra_headers,
            };
            Ok(Arc::new(OpenAiCompatProvider::new(compat)?))
        }
        ProviderKind::Anthropic => {
            bail!(
                "Native Anthropic provider is not implemented yet. \
                 Add `crates/harness-core/src/provider/anthropic.rs` and wire `ProviderKind::Anthropic` in `build_provider`, \
                 or route Claude models through `--provider openrouter` in the meantime."
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_provider_kinds_and_aliases() {
        assert_eq!("gemini".parse::<ProviderKind>().unwrap(), ProviderKind::Gemini);
        assert_eq!("google".parse::<ProviderKind>().unwrap(), ProviderKind::Gemini);
        assert_eq!("openai".parse::<ProviderKind>().unwrap(), ProviderKind::OpenAi);
        assert_eq!(
            "anthropic".parse::<ProviderKind>().unwrap(),
            ProviderKind::Anthropic
        );
        assert_eq!(
            "open-router".parse::<ProviderKind>().unwrap(),
            ProviderKind::OpenRouter
        );
        assert_eq!(
            "ollama".parse::<ProviderKind>().unwrap(),
            ProviderKind::OpenAiCompat
        );
        assert!("unknown".parse::<ProviderKind>().is_err());
    }

    #[test]
    fn builds_gemini_provider_and_rejects_unimplemented_anthropic() {
        let gemini = build_provider(ProviderConfig::gemini("test-key"));
        assert!(gemini.is_ok());

        let anthropic = build_provider(ProviderConfig {
            kind: ProviderKind::Anthropic,
            api_key: Some("sk-ant-test".into()),
            base_url: None,
            extra_headers: Vec::new(),
        });
        assert!(anthropic.is_err());
    }
}
