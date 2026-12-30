import { ArrowRight, CircuitBoard, ShieldCheck, Terminal } from "lucide-react";
import { Link } from "react-router-dom";
import { useEdition } from "@/edition";
import { PublicLayout } from "@/apps/web/components/site-layout";
import { BoardVisual } from "@/apps/web/components/board-visual";
import { DeviceCatalog } from "@/apps/web/pages/DeviceCatalog";
import { Button } from "@/components/ui/button";

export function Devices() {
  const publicEdition = useEdition().enabled;
  return (
    <PublicLayout>
      <main className="public-inner-page devices-page">
        <section className="device-product-hero">
          <div className="inner-hero">
            <span className="section-label">YOUR HARDWARE. ONE WORKSPACE.</span>
            <h1>
              让硬件资源，<em>成为研发的助力。</em>
            </h1>
            <p>
              从一块开发板到整个实验室，统一管理设备配置、启动方式与调试入口。用清晰的资源目录，连接每一次构建与验证。
            </p>
            <div className="hero-actions">
              <Button asChild>
                <a href="#device-catalog">
                  浏览设备 <ArrowRight size={16} />
                </a>
              </Button>
              <Button asChild variant="outline">
                <Link to="/docs?page=devices">设备使用指南</Link>
              </Button>
            </div>
            <div className="device-capabilities">
              <span>
                <CircuitBoard /> 实体与虚拟设备
              </span>
              <span>
                <Terminal /> 串口与命令行
              </span>
              <span>
                <ShieldCheck />{" "}
                {publicEdition ? "按授权时段使用" : "本地免登录直连"}
              </span>
            </div>
          </div>
          <BoardVisual label="DEVICE PLATFORM" compact />
        </section>
        <section className="device-value-strip" aria-label="设备平台能力">
          <div>
            <span>01 / CONNECT</span>
            <h2>发现与配置</h2>
            <p>集中维护板型、启动配置和设备标识。</p>
          </div>
          <div>
            <span>02 / WORK</span>
            <h2>开发与调试</h2>
            <p>通过 CLI 连接串口、投递固件和启动系统。</p>
          </div>
          <div>
            <span>03 / COLLABORATE</span>
            <h2>{publicEdition ? "时段与协作" : "本地工作流"}</h2>
            <p>
              {publicEdition
                ? "查看使用日历，按需申请设备使用时间。"
                : "直接连接本地控制器，管理设备与短期会话。"}
            </p>
          </div>
        </section>
        <DeviceCatalog />
        <div className="inner-callout">
          <div>
            <span className="section-label">BUILD WHAT COMES NEXT</span>
            <h2>开始你的下一次硬件验证。</h2>
            <p>
              {publicEdition
                ? "进入个人工作台，查看租赁并申请设备使用时段。"
                : "打开本地控制台，配置你的第一块开发板。"}
            </p>
          </div>
          <Button asChild>
            <a href={publicEdition ? "/account" : "/qcl/overview"}>
              {publicEdition ? "个人工作台" : "进入控制台"}
              <ArrowRight size={16} />
            </a>
          </Button>
        </div>
      </main>
    </PublicLayout>
  );
}
