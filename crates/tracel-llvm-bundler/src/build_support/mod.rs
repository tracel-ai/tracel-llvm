//! Code of the build script, which `include!`s each file, compiled here for
//! its tests and for the checksums xtask publishes.

pub mod checksums;

#[cfg(test)]
mod archive;
#[cfg(test)]
mod command;
#[cfg(test)]
mod install;
#[cfg(test)]
mod sidecar;
#[cfg(test)]
mod test_dir;
