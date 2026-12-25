use crate::AppState;
pub use ostool_service::admin_power::AdminPower;
use ostool_service::admin_power::{PowerHost, PowerRequest};
#[async_trait::async_trait]
impl PowerHost for AppState {
    type Context = crate::audit::Context;
    async fn completed(
        &self,
        context: &Self::Context,
        request: &PowerRequest,
        success: bool,
        elapsed: std::time::Duration,
    ) {
        crate::audit::event(
            self,
            context,
            if success {
                "power.completed"
            } else {
                "power.failed"
            },
            if success {
                "电源操作完成"
            } else {
                "电源操作失败"
            },
            "power-actions",
            Some(&request.request_id),
            success,
            serde_json::json!({"action":request.action,"duration_ms":elapsed.as_millis() as i64}),
        )
        .await;
    }
    async fn recovered(&self, context: &Self::Context, id: &str, success: bool) {
        crate::audit::event(
            self,
            context,
            "power.recovery",
            "恢复电源按键触点",
            "power-actions",
            Some(id),
            success,
            serde_json::json!({}),
        )
        .await;
    }
}
