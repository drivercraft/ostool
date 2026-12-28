import { Github } from "lucide-react";
import { PublicLayout } from "@/apps/web/components/site-layout";
import { Button } from "@/components/ui/button";

export function About() {
  return (
    <PublicLayout>
      <main className="public-inner-page about-page">
        <div className="inner-hero">
          <span className="section-label">OPEN SOURCE</span>
          <h1>为真实硬件而生的工具。</h1>
          <p>
            ostool
            是一个面向嵌入式开发团队的开源工具链，连接构建、启动和设备管理的每一个环节。
          </p>
          <Button asChild>
            <a href="https://github.com/drivercraft/ostool">
              在 GitHub 上查看 <Github size={15} />
            </a>
          </Button>
        </div>
      </main>
    </PublicLayout>
  );
}
