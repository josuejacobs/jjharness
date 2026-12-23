//! CLI configuration resolution across providers (Gemini, OpenAI, OpenRouter,
//! Anthropic, and custom OpenAI-compatible endpoints) plus XDG-compliant default
//! paths for session storage and log files.

use std::path::PathBuf;

use anyhow::{bail, Result};
use directories::ProjectDirs;
use harness_core::{
    ProviderConfig, ProviderKind, DEFAULT_GEMINI_MODEL, DEFAULT_OPENAI_MODEL,
    DEFAULT_OPENROUTER_MODEL,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedProvider {
    pub kind: ProviderKind,
    pub base_url: Option<String>,
    pub api_key: Option<String>,
    pub model: String,
    pub extra_headers: Vec<(String, String)>,
}

impl ResolvedProvider {
    pub fn into_provider_config(self) -> ProviderConfig {
        ProviderConfig {
            kind: self.kind,
            api_key: self.api_key,
            base_url: self.base_url,
            extra_headers: self.extra_headers,
        }
    }

    pub fn display_base_url(&self) -> &str {
        self.base_url
            .as_deref()
            .or_else(|| self.kind.descriptor().default_base_url)
            .unwrap_or("(custom)")
    }
}

/// Inputs gathered from CLI flags and environment variables.
#[derive(Debug, Default, Clone)]
pub struct ProviderInputs {
    pub provider: Option<ProviderKind>,
    pub base_url: Option<String>,
    pub api_key: Option<String>,
    pub model: Option<String>,
    pub gemini_api_key: Option<String>,
    pub openrouter_api_key: Option<String>,
    pub openai_api_key: Option<String>,
    pub anthropic_api_key: Option<String>,
}

fn non_empty(val: Option<String>) -> Option<String> {
    val.map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

fn infer_kind_from_base_url(base_url: &str) -> ProviderKind {
    let lower = base_url.to_ascii_lowercase();
    if lower.contains("generativelanguage.googleapis.com") && !lower.contains("/openai") {
        ProviderKind::Gemini
    } else if lower.contains("openrouter.ai") {
        ProviderKind::OpenRouter
    } else if lower.contains("api.anthropic.com") {
        ProviderKind::Anthropic
    } else if lower.contains("api.openai.com") {
        ProviderKind::OpenAi
    } else {
        ProviderKind::OpenAiCompat
    }
}

fn infer_kind_from_model(model: &str) -> Option<ProviderKind> {
    let lower = model.trim().to_ascii_lowercase();
    if lower.starts_with("gemini") || lower.starts_with("models/gemini") {
        Some(ProviderKind::Gemini)
    } else {
        None
    }
}

/// Resolve provider kind, base URL, API key, and default model from CLI args + env vars.
pub fn resolve_provider(inputs: ProviderInputs) -> Result<ResolvedProvider> {
    let base_url_override = non_empty(inputs.base_url);
    let api_key_override = non_empty(inputs.api_key);
    let model_override = non_empty(inputs.model);

    let gemini_key = non_empty(inputs.gemini_api_key);
    let openrouter_key = non_empty(inputs.openrouter_api_key);
    let openai_key = non_empty(inputs.openai_api_key);
    let anthropic_key = non_empty(inputs.anthropic_api_key);

    let kind = if let Some(explicit) = inputs.provider {
        explicit
    } else if let Some(ref url) = base_url_override {
        infer_kind_from_base_url(url)
    } else if gemini_key.is_some() {
        ProviderKind::Gemini
    } else if openrouter_key.is_some() {
        ProviderKind::OpenRouter
    } else if openai_key.is_some() {
        ProviderKind::OpenAi
    } else if anthropic_key.is_some() {
        ProviderKind::Anthropic
    } else if api_key_override.is_some() {
        model_override
            .as_deref()
            .and_then(infer_kind_from_model)
            .unwrap_or(ProviderKind::OpenRouter)
    } else {
        bail!(
            "No LLM provider configured.\n\
             Set one of:\n\
               • GEMINI_API_KEY (uses native Gemini provider + default model {DEFAULT_GEMINI_MODEL})\n\
               • OPENROUTER_API_KEY (uses OpenRouter + default model {DEFAULT_OPENROUTER_MODEL})\n\
               • OPENAI_API_KEY (uses OpenAI + default model {DEFAULT_OPENAI_MODEL})\n\
               • --provider gemini --api-key <key> --model <model>\n\
               • --base-url http://localhost:11434/v1 --model <model> (for local Ollama/vLLM)"
        );
    };

    let api_key = match kind {
        ProviderKind::Gemini => api_key_override.or(gemini_key),
        ProviderKind::OpenRouter => api_key_override.or(openrouter_key),
        ProviderKind::OpenAi => api_key_override.or(openai_key),
        ProviderKind::Anthropic => api_key_override.or(anthropic_key),
        ProviderKind::OpenAiCompat => api_key_override
            .or(openai_key)
            .or(openrouter_key)
            .or(gemini_key),
    };

    let desc = kind.descriptor();
    let base_url = base_url_override.or_else(|| desc.default_base_url.map(str::to_string));
    let model = model_override.unwrap_or_else(|| desc.default_model.to_string());
    let extra_headers = if kind == ProviderKind::OpenRouter {
        vec![("X-Title".to_string(), "jj-harness".to_string())]
    } else {
        Vec::new()
    };

    Ok(ResolvedProvider {
        kind,
        base_url,
        api_key,
        model,
        extra_headers,
    })
}

pub fn default_sessions_dir() -> PathBuf {
    if let Some(dirs) = ProjectDirs::from("", "", "jj-harness") {
        dirs.data_local_dir().join("sessions")
    } else {
        PathBuf::from(".jj-harness").join("sessions")
    }
}

pub fn default_log_file() -> PathBuf {
    if let Some(dirs) = ProjectDirs::from("", "", "jj-harness") {
        dirs.state_dir()
            .unwrap_or_else(|| dirs.data_local_dir())
            .join("harness.log")
    } else {
        PathBuf::from(".jj-harness").join("harness.log")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use harness_core::{DEFAULT_GEMINI_BASE_URL, DEFAULT_OPENAI_URL, DEFAULT_OPENROUTER_URL};

    #[test]
    fn resolves_gemini_when_gemini_key_present() {
        let resolved = resolve_provider(ProviderInputs {
            gemini_api_key: Some("gem-secret".into()),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(resolved.kind, ProviderKind::Gemini);
        assert_eq!(resolved.base_url.as_deref(), Some(DEFAULT_GEMINI_BASE_URL));
        assert_eq!(resolved.api_key.as_deref(), Some("gem-secret"));
        assert_eq!(resolved.model, DEFAULT_GEMINI_MODEL);
    }

    #[test]
    fn resolves_gemini_from_explicit_model_and_api_key() {
        let resolved = resolve_provider(ProviderInputs {
            api_key: Some("gem-secret".into()),
            model: Some("gemini-3.5-flash-lite".into()),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(resolved.kind, ProviderKind::Gemini);
        assert_eq!(resolved.model, "gemini-3.5-flash-lite");
    }

    #[test]
    fn resolves_openrouter_by_default_when_key_present() {
        let resolved = resolve_provider(ProviderInputs {
            openrouter_api_key: Some("or-secret".into()),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(resolved.kind, ProviderKind::OpenRouter);
        assert_eq!(resolved.base_url.as_deref(), Some(DEFAULT_OPENROUTER_URL));
        assert_eq!(resolved.api_key.as_deref(), Some("or-secret"));
        assert_eq!(resolved.model, DEFAULT_OPENROUTER_MODEL);
        assert!(!resolved.extra_headers.is_empty());
    }

    #[test]
    fn resolves_openai_when_only_openai_key_present() {
        let resolved = resolve_provider(ProviderInputs {
            openai_api_key: Some("sk-secret".into()),
            model: Some("gpt-4.1".into()),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(resolved.kind, ProviderKind::OpenAi);
        assert_eq!(resolved.base_url.as_deref(), Some(DEFAULT_OPENAI_URL));
        assert_eq!(resolved.api_key.as_deref(), Some("sk-secret"));
        assert_eq!(resolved.model, "gpt-4.1");
    }

    #[test]
    fn resolves_local_ollama_without_api_key() {
        let resolved = resolve_provider(ProviderInputs {
            base_url: Some("http://localhost:11434/v1".into()),
            model: Some("qwen2.5-coder".into()),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(resolved.kind, ProviderKind::OpenAiCompat);
        assert_eq!(resolved.base_url.as_deref(), Some("http://localhost:11434/v1"));
        assert_eq!(resolved.api_key, None);
        assert_eq!(resolved.model, "qwen2.5-coder");
    }

    #[test]
    fn explicit_provider_overrides_env_autodetect() {
        let resolved = resolve_provider(ProviderInputs {
            provider: Some(ProviderKind::OpenAi),
            gemini_api_key: Some("gem-secret".into()),
            openai_api_key: Some("sk-secret".into()),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(resolved.kind, ProviderKind::OpenAi);
        assert_eq!(resolved.api_key.as_deref(), Some("sk-secret"));
    }

    #[test]
    fn errors_when_no_provider_configured() {
        assert!(resolve_provider(ProviderInputs::default()).is_err());
    }
}
