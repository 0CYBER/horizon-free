/// At the reporter's measured ceiling of about 1.8 KB per frame, 128 MiB
/// covers about 70k plain frames, including Java's deepest reported 59k case.
#[cfg(not(target_os = "ios"))]
pub const GUEST_STACK_BYTES: usize = 128 * 1024 * 1024;
/// On iOS, WASM mods run under Pulley64 with a heap-allocated 2 MiB stack
/// rather than native frames on the OS thread stack; reserving 136 MiB per
/// worker thread exhausts thread stack limits with EAGAIN (os error 35).
#[cfg(target_os = "ios")]
pub const GUEST_STACK_BYTES: usize = 2 * 1024 * 1024;
/// Room for Rust host frames below the guest and synchronous host imports above it.
pub const HOST_HEADROOM: usize = 8 * 1024 * 1024;
