//! Host/WIT primitives: async runtime, filesystem mapping, HTTP client, and
//! path helpers. This layer only talks to `ride:kernel/{sys,process,config-store}`
//! and `wasi:http`.

pub mod config;
pub mod fs;
pub mod http;
pub mod paths;
pub mod rt;
