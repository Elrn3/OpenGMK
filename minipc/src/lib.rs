//! A small PC, just big enough to run the exe of a GameMaker: Studio game (IWannaOpen, not part of OpenGMK).
//!
//! Games made with the YoYo Compiler have no bytecode that a runner could run: their code is machine code for 32-bit
//! Windows, together with GameMaker's own runtime in one exe. So this runs the exe as it is. `cpu` is an interpreter
//! for its machine code, which makes no machine code itself (no JIT), and `windows` stands in for the parts of Windows
//! that the runtime uses. The program sees nothing of the real computer: what it draws, plays and saves goes through
//! the `Host` that the front end gives.

pub mod cpu;
pub mod dds;
pub mod graphics;
pub mod memory;
pub mod pe;
pub mod windows;
