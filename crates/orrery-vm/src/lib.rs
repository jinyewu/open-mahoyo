//! A deterministic, host-clocked interpreter. Both entry points run CHS instructions.
mod demo;
mod opcodes;
#[cfg(test)]
mod tests;
mod vm;

pub use demo::DemoEngine;
pub use vm::MahoyoRuntime;
