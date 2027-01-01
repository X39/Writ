//! Writ runtime: register-based virtual machine for executing compiled Writ IL.
//!
//! ## Module structure
//!
//! - `value`          -- Value type, HeapRef, GenHandle, TaskId, EntityId
//! - `heap`           -- Bump-allocated heap for value storage
//! - `gc`             -- Mark-sweep garbage collector
//! - `entity`         -- Script fields of the entities of the host
//! - `frame`          -- Call frame stack management
//! - `task`           -- Task state machine and cooperative yielding
//! - `host`           -- RuntimeHost trait and host request/response protocol
//! - `host_entities`  -- List of entities for a host without its own
//! - `error`          -- RuntimeError, CrashInfo, HostError types
//! - `domain`         -- Type/method/field resolution from loaded modules
//! - `loader`         -- Module loading and validation
//! - `dispatch`       -- Instruction dispatch loop
//! - `scheduler`      -- Multi-task round-robin scheduler
//! - `runtime`        -- Top-level Runtime API and RuntimeBuilder
//! - `save`           -- Saving the state of all scripts, and going on with it later
//! - `virtual_module` -- writ-runtime built-in module (Option, Result, Range, contracts)
//! - `extern_registry`-- ExternRegistry builder for game-engine extern dispatch

mod aside;
pub(crate) mod dispatch;
pub mod domain;
mod domain_dispatch;
pub mod entity;
mod entity_fields;
pub mod error;
pub mod extern_registry;
pub mod frame;
mod full_type;
pub mod gc;
mod globals;
pub mod heap;
pub mod host;
pub mod host_entities;
pub mod loader;
mod reach;
pub mod reflection;
pub mod runtime;
mod save;
pub mod scheduler;
mod shown;
pub mod task;
mod type_names;
mod type_specs;
pub mod value;
pub mod virtual_module;

pub use domain::{
    Domain, DomainAttributeMatch, ResolvedField, ResolvedMethod, ResolvedRefs, ResolvedType,
};
pub use entity::{ComponentType, ComponentValues, EntityRegistry, EntityState, EntityType};
pub use entity_fields::{FieldsError, ForgetError};
pub use error::{CrashInfo, HostError, RuntimeError, StackFrame};
pub use extern_registry::{DeferredCall, ExternHandler, ExternHost, ExternRegistry};
pub use frame::{CallFrame, FrameLocation, RegisterPool};
pub use full_type::FullType;
pub use gc::{GcHeap, GcMode, GcStats};
pub use heap::BumpHeap;
pub use host::{
    AttributeMatch, DebugAction, HostRequest, HostResponse, LogLevel, ModuleAttributeView,
    NullHost, RequestId, RuntimeHost,
};
pub use host_entities::HostEntities;
pub use loader::LoadedModule;
pub use reflection::ReflectionIndex;
pub use runtime::{ExecutionLimit, PendingRequest, Runtime, RuntimeBuilder, TickResult};
pub use save::{RestoreError, SaveError};
pub use shown::{Shown, ShownValue};
pub use task::{SuspendReason, Task, TaskState};
pub use value::{EntityId, GenHandle, HeapRef, TaskId, Value};
pub use writ_module::HookKind;
