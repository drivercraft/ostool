import { admin } from "@/api/events";
import { usePermissions } from "@/components/permissions";
import { Notice } from "@/components/forms";
import {
  useLocation,
  useNavigationType,
  useSearchParams,
} from "react-router-dom";
import { useLayoutEffect, useState } from "react";
import { useEdition } from "@/edition";
import { Tabs, TabsList, TabsTrigger, TabsContent } from "@/components/ui/tabs";
import SiteSettings from "./SiteSettings";
import Server from "./Server";
import Tftp from "./Tftp";
import { Accounts } from "./Accounts";

export default function SystemSettings() {
  const publicEdition = useEdition().enabled;
  const [params, setParams] = useSearchParams();
  const { can } = usePermissions();
  const tabs = [
    ...(can("site.read")
      ? ["site", ...(publicEdition ? ["terms", "privacy"] : [])]
      : []),
    ...(can("server.read")
      ? ["server", ...(admin.capabilities.tftp_management ? ["tftp"] : [])]
      : []),
    ...(publicEdition && can("security.read") ? ["security", "email"] : []),
  ];
  const routeTab = tabs.includes(params.get("tab") ?? "")
    ? params.get("tab")!
    : (tabs[0] ?? "");
  const location = useLocation();
  const navigationType = useNavigationType();
  const [tab, setTab] = useState(routeTab);
  useLayoutEffect(() => {
    // 标签点击立即更新界面；路由过渡不能将刚选择的标签切回旧值。
    // 浏览器前后导航和外部链接仍按地址恢复标签。
    if (navigationType === "POP" || location.state?.settingsTab !== routeTab) {
      setTab(routeTab);
    }
  }, [location.key, location.state, navigationType, routeTab]);
  if (!tabs.length) return <Notice>当前角色没有系统设置权限。</Notice>;
  return (
    <>
      <Tabs
        className="workspace-tabs system-settings"
        activationMode="manual"
        value={tab}
        onValueChange={(value) => {
          setTab(value);
          setParams({ tab: value }, { state: { settingsTab: value } });
        }}
      >
        <TabsList className="system-tabs" aria-label="系统设置">
          {tabs.includes("site") && (
            <TabsTrigger value="site">站点信息</TabsTrigger>
          )}
          {tabs.includes("terms") && (
            <TabsTrigger value="terms">用户协议</TabsTrigger>
          )}
          {tabs.includes("privacy") && (
            <TabsTrigger value="privacy">隐私政策</TabsTrigger>
          )}
          {tabs.includes("email") && (
            <TabsTrigger value="email">邮件服务</TabsTrigger>
          )}
          {tabs.includes("server") && (
            <TabsTrigger value="server">网络与上传</TabsTrigger>
          )}
          {tabs.includes("tftp") && (
            <TabsTrigger value="tftp">TFTP 服务</TabsTrigger>
          )}
          {tabs.includes("security") && (
            <TabsTrigger value="security">登录与安全</TabsTrigger>
          )}
        </TabsList>
        {tabs
          .filter((group) => ["site", "terms", "privacy"].includes(group))
          .map((group) => (
            <TabsContent
              key={group}
              value={group}
              forceMount
              hidden={tab !== group}
            >
              <SiteSettings group={group} />
            </TabsContent>
          ))}
        {tabs.includes("server") && (
          <TabsContent value="server" forceMount hidden={tab !== "server"}>
            <Server />
          </TabsContent>
        )}
        {tabs.includes("tftp") && (
          <TabsContent value="tftp" forceMount hidden={tab !== "tftp"}>
            <Tftp />
          </TabsContent>
        )}
        {(["email", "security"] as const)
          .filter((group) => tabs.includes(group))
          .map((group) => (
            <TabsContent
              key={group}
              value={group}
              forceMount
              hidden={tab !== group}
            >
              <Accounts group={group} />
            </TabsContent>
          ))}
      </Tabs>
    </>
  );
}
