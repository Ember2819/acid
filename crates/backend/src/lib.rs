//! Everything in a session that goes on without a window: its terminals and
//! layout, the agents in them, their messages and tasks, and what they used.
//!
//! No part of this crate knows a toolkit or a display. The compiler enforces
//! that, because it does not depend on one.
pub mod activity;
pub mod agents;
pub mod blueprint;
pub mod contrast;
pub mod control;
pub mod copy_mode;
pub mod hub;
pub mod input;
pub mod inventory;
pub mod keys;
pub mod launch;
pub mod layout;
pub mod paste;
mod process;
pub mod prompts;
pub mod remote;
pub mod resources;
pub mod session;
pub mod settings;
pub mod terminal;
pub mod text_index;
pub mod theme;
pub mod usage;
pub mod worktree;
