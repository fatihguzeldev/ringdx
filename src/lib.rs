//! DirectX graphics behavior on shared image storage.
pub mod direct2d;
pub mod direct3d;
pub mod direct3d11;
pub mod directdraw;
pub mod directwrite;
pub mod dxcore;
pub mod dxgi;
pub mod graphics;
pub mod shaders;

#[cfg(test)]
#[allow(dead_code)]
#[path = "../tests/support/dxbc.rs"]
pub(crate) mod test_dxbc;

#[cfg(target_arch = "wasm32")]
pub mod webgpu;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod webgpu {
    mod grid;
    #[path = "programmable/polygon.rs"]
    mod polygon;
    #[path = "programmable/rebase.rs"]
    mod rebase;
    mod stream;
    mod uav_budget;
}

#[cfg(test)]
pub(crate) mod test_alloc;
