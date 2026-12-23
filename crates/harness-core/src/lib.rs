//! Core agent execution engine, modular trait seams, built-in tools,
//! LLM provider adapters, session persistence, and the in-process runtime.

pub mod approval;
pub mod provider;
pub mod runtime;
pub mod store;
pub mod tools;
pub mod traits;
pub mod types;

pub use approval::ApprovalBroker;
pub use provider::gemini::{GeminiConfig, GeminiProvider, DEFAULT_GEMINI_BASE_URL, DEFAULT_GEMINI_MODEL};
pub use provider::openai_compat::{OpenAiCompatConfig, OpenAiCompatProvider};
pub use provider::{
    build_provider, ProviderConfig, ProviderDescriptor, ProviderKind, DEFAULT_ANTHROPIC_MODEL,
    DEFAULT_ANTHROPIC_URL, DEFAULT_CUSTOM_MODEL, DEFAULT_OPENAI_MODEL, DEFAULT_OPENAI_URL,
    DEFAULT_OPENROUTER_MODEL, DEFAULT_OPENROUTER_URL,
};
pub use runtime::{HarnessConfig, HarnessRuntime, InProcessClient};
pub use store::{JsonlSessionStore, MemorySessionStore};
pub use tools::{default_tool_registry, truncate_output};
pub use traits::{
    Compactor, DefaultPolicyEngine, HookAction, LifecycleHook, LlmProvider, NoopCompactor,
    NoopHook, PolicyDecision, PolicyEngine, SessionStore, Tool, ToolContext, ToolOutput,
    ToolRegistry,
};
pub use types::{
    ChatMessage, ChatRequest, ChatRole, LlmEvent, LlmFinishReason, LlmStream, ToolCall,
    ToolDefinition,
};
