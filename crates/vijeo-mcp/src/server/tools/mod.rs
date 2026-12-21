//! MCP tool handlers split by domain and composed into a single ToolRouter.

mod analysis;
mod io;
mod panels;
mod projects;
mod subsystems;
mod system;
mod variables;

use rmcp::handler::server::router::tool::ToolRouter;

use super::{
    error_result, ops, paginate, panel_object_matches, trim_build_output, ToolResult, VijeoServer,
};

impl VijeoServer {
    pub(super) fn tool_router() -> ToolRouter<Self> {
        Self::tools_system()
            + Self::tools_projects()
            + Self::tools_variables()
            + Self::tools_panels()
            + Self::tools_io()
            + Self::tools_subsystems()
            + Self::tools_analysis()
    }
}