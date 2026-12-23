#[path = "../support/node_bin.rs"]
mod node_bin;

mod blood_interop;
mod mcp_api_key_auth_header;
mod mcp_oauth_start_security;
mod mcp_oauth_token_endpoint_auth_method;
mod mcp_protocol_eras;
mod mcp_tool_cache_concurrency;
mod mcp_transports_oauth_and_cache;
mod plugin_mcp_layer_ts_parity;
mod plugin_mcp_path_resolution_ts_compat;
mod plugin_overrides_ts_compat;
mod stdio_auth_none_and_credential_key_tests;
#[cfg(unix)]
mod workspace_cowork_symlink_confinement;
