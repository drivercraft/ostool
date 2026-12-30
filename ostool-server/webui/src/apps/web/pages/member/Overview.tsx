import { Link } from "react-router-dom";
import { ArrowRight } from "lucide-react";
import { type AuthUser } from "@/types/api.generated";
import { useAccountResource } from "@/api/events";
import { Button } from "@/components/ui/button";
import { Badge } from "@/components/ui/badge";
import { Heading, RentalActions } from "./layout";

export function Overview({ user }: { user: AuthUser }) {
  const summary = useAccountResource("account_summary");
  const instant = user.is_admin || user.permissions?.includes("board.instant");
  return (
    <>
      <Heading
        title={`你好，${user.display_name || user.username || "开发者"}`}
        text="查看设备使用安排，继续你的开发工作。"
        action={<RentalActions />}
      />
      <div className="member-metrics">
        {[
          ["使用中的租赁", summary?.active ?? "—", "/account/rentals"],
          ["即将开始", summary?.scheduled ?? "—", "/account/rentals"],
          ["待审核申请", summary?.pending ?? "—", "/account/requests"],
        ].map(([label, count, path]) => (
          <Link key={label} to={String(path)}>
            <span>{label}</span>
            <strong>{count}</strong>
            <small>查看详情 →</small>
          </Link>
        ))}
      </div>
      <div className="member-overview-grid">
        <section className="member-card member-access-card">
          <div className="member-card-heading">
            <h2>连接开发板</h2>
            <Badge variant={instant ? "success" : "info"}>
              {instant ? "符合条件自动审批" : "需管理员审批"}
            </Badge>
          </div>
          <p>
            {instant
              ? "先选择开发板的可用时段并提交申请，符合设备范围、时长和并发限制时自动通过。"
              : "租赁审核通过后，在分配的使用时段内登录 ostool 并连接开发板。"}
          </p>
          {instant && (
            <dl className="member-access-limits">
              <div>
                <dt>单次最长</dt>
                <dd>
                  {user.allocation_policy?.max_duration_minutes ?? 480} 分钟
                </dd>
              </div>
              <div>
                <dt>同板型预约并发</dt>
                <dd>
                  {user.allocation_policy?.max_concurrent_sessions ?? 2} 台
                </dd>
              </div>
            </dl>
          )}
          <code className="member-command">ostool login</code>
          <div className="member-access-actions">
            <Button asChild variant="outline">
              <Link to="/docs?page=cli">
                CLI 使用说明 <ArrowRight />
              </Link>
            </Button>
            <Link className="member-text-link" to="/account/tokens">
              管理访问令牌
            </Link>
          </div>
        </section>
        <section className="member-card member-account-summary">
          <h2>当前账号</h2>
          <dl className="member-facts">
            <div>
              <dt>登录账号</dt>
              <dd>{user.username || user.email}</dd>
            </div>
            <div>
              <dt>账号类型</dt>
              <dd>{user.is_admin ? "管理员" : "成员"}</dd>
            </div>
            <div>
              <dt>管理后台</dt>
              <dd>
                {(user.can_access_admin ?? user.is_admin) ? "已授权" : "未授权"}
              </dd>
            </div>
          </dl>
          <div className="member-access-actions">
            <Button asChild variant="outline">
              <Link to="/account/profile">编辑资料</Link>
            </Button>
            <Link className="member-text-link" to="/account/security">
              管理账号安全 <ArrowRight size={16} />
            </Link>
          </div>
        </section>
      </div>
    </>
  );
}
