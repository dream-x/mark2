//! `mark2-core` — UI-agnostic ядро agent harness.
//!
//! Здесь живут нейтральные типы сообщений ([`message`]), SQ/EQ-протокол
//! ([`event`]: `Op` внутрь / `Event` наружу), trait `Provider`, тулы, agent
//! loop, запись сессий, компакция контекста, память агента ([`memory`]) и
//! скиллы — инструкции, подгружаемые по требованию ([`skills`]).
//!
//! Модули объявлены заранее — по одному на таск плана
//! `docs/plans/20260824-rust-agent-harness.md`, чтобы параллельные волны
//! реализации не пересекались в общих файлах.

pub mod agent;
pub mod compact;
pub mod config;
pub mod event;
pub mod memory;
pub mod message;
pub mod permission;
pub mod post_edit;
pub mod prompt;
pub mod provider;
pub mod session;
pub mod skills;
pub mod tools;

pub use agent::{Agent, AgentConfig, AgentHandle};
pub use compact::{CompactionConfig, CompactionError, CompactionOutcome};
pub use config::{
    AgentSettings, Config, ConfigError, ModelConfig, ModelSettings, ProviderConfig, WebConfig,
};
pub use event::{ApprovalDecision, Event, Guard, Op, StopReason};
pub use memory::Memory;
pub use message::{ContentBlock, Message, MessageMetadata, Role, Usage};
pub use permission::{PermissionCheck, PermissionPolicy};
pub use post_edit::PostEditCheck;
pub use skills::Skill;

/// Версия ядра.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
