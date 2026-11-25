use thiserror::Error;

/// Errors returned by `celari-render` CPU and GPU renderers.
#[derive(Debug, Error)]
pub enum RenderError {
    /// Width or height is zero.
    #[error("invalid render dimensions {width}x{height} (must be non-zero)")]
    InvalidDimensions { width: u32, height: u32 },

    /// `vello_cpu` targets are indexed by `u16` dimensions.
    #[error("CPU renderer dimensions {width}x{height} exceed u16::MAX ({max})", max = u16::MAX)]
    CpuDimensionsTooLarge { width: u32, height: u32 },

    /// No compatible `wgpu` adapter was available on the system.
    #[error("no compatible wgpu GPU adapter found")]
    NoGpuAdapter,

    /// Failed to request a `wgpu` device from an adapter.
    #[error("failed to request wgpu device: {0}")]
    DeviceRequest(#[from] wgpu::RequestDeviceError),

    /// Vello GPU renderer failed.
    #[error("vello GPU rendering failed: {0}")]
    Vello(#[from] vello::Error),

    /// Staging buffer readback mapping failed.
    #[error("GPU staging buffer map failed: {0}")]
    BufferMap(#[from] wgpu::BufferAsyncError),

    /// Staging buffer mapped range view failed.
    #[error("GPU staging buffer mapped range error: {0}")]
    BufferMapRange(#[from] wgpu::MapRangeError),

    /// `wgpu` device polling failed.
    #[error("GPU device poll failed: {0}")]
    DevicePoll(#[from] wgpu::PollError),

    /// Internal readback callback channel disconnected unexpectedly.
    #[error("staging buffer map channel closed unexpectedly")]
    ChannelClosed,
}
