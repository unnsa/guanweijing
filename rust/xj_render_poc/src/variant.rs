//! 构建变体：默认是开发版；`--features sale` 构建标准版。
//!
//! 两个变体共用同一份渲染/采集代码，差异用 `IS_SALE` 或
//! `#[cfg(feature = "sale")]` 控制。

/// 是否为标准版（cargo build --features sale）
pub const IS_SALE: bool = cfg!(feature = "sale");

/// 关于页显示的版本标签
pub const EDITION: &str = if IS_SALE { "标准版" } else { "开发版" };