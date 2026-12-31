//! The exit of a tunnel as a program. It takes everything, from the port to the
//! users, from the panel behind its sync address.

#[cfg(unix)]
mod document;
#[cfg(unix)]
mod program;
#[cfg(unix)]
mod run;

#[cfg(unix)]
fn main() {
    program::main()
}

#[cfg(not(unix))]
fn main() {
    eprintln!("mpx-exit runs on Linux");
    std::process::exit(1);
}
