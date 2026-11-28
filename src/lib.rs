pub mod direct3d;
pub mod directdraw;
pub mod graphics;

#[cfg(target_arch = "wasm32")]
mod browser;
#[cfg(target_arch = "wasm32")]
mod webgpu;

#[cfg(target_arch = "wasm32")]
pub use browser::BrowserSession;
