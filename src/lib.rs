#[cfg(not(all(target_arch = "x86_64", target_os = "linux")))]
compile_error!("mt2d builds only for x86_64 Linux: the event record layout is specific to it");

pub mod codes;
pub mod coast;
pub mod curve;
pub mod mirror;
pub mod pad;
pub mod service;
pub mod settings;
pub mod sys;
pub mod uinput;
