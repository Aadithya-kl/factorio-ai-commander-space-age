//! L4 纯函数路由：传送带（区间连通预检 + A*）、流体管线、铁路、无人机网几何。
pub mod belt_router;
pub mod span;

pub use belt_router::{route_with_retry, RouteError, RouteResult, Router};
pub mod pipe_router;
pub mod rail_router;
pub mod robonet_geom;

pub(crate) mod fluid_manifold;
