import { formatDateTime as date } from "@/utils/time";
import { useState, type FormEvent } from "react";
import { api } from "@/api/resources";
import { useAccountResource } from "@/api/events";
import { Button } from "@/components/ui/button";
import { Skeleton } from "@/components/ui/skeleton";
import {
  TextField,
  DataTable,
  Row,
  Cell,
  ConfirmAction,
  useAction,
} from "@/components/forms";
import { ListLayoutToggle } from "@/components/list-layout";
import { Heading, MemberList } from "./layout";

export function Tokens() {
  const tokens = useAccountResource("personal_tokens");
  const [name, setName] = useState("ostool CLI"),
    [days, setDays] = useState("90"),
    [secret, setSecret] = useState("");
  const task = useAction();
  async function create(e: FormEvent) {
    e.preventDefault();
    setSecret("");
    await task.run(async () => {
      const result = await api.createPersonalAccessToken(name, Number(days));
      setSecret(result.token);
    }, "个人访问令牌已创建");
  }
  return (
    <>
      <Heading
        title="个人访问令牌"
        text="为 ostool CLI 创建、查看和撤销访问凭据。"
      />
      <form className="member-card member-form" onSubmit={create}>
        <TextField
          label="令牌名称"
          value={name}
          required
          maxLength={120}
          onValue={setName}
        />
        <TextField
          label="有效期（天）"
          type="number"
          required
          min={1}
          max={365}
          value={days}
          onValue={setDays}
        />
        <Button disabled={task.pending}>创建令牌</Button>
        {secret && (
          <div className="token-result" role="status">
            <strong>令牌仅显示一次，请立即复制：</strong>
            <code>{secret}</code>
            <span>用于 ostool login --with-token</span>
          </div>
        )}
      </form>
      <MemberList storageKey="tokens">
        <div className="member-list-tools">
          <h2>已有令牌</h2>
          <ListLayoutToggle />
        </div>
        {!tokens ? (
          <Skeleton className="h-24 w-full" />
        ) : (
          <DataTable
            headers={["名称", "创建时间", "过期时间", "操作"]}
            empty={!tokens.length}
          >
            {tokens.map((t) => (
              <Row key={t.id}>
                <Cell>{t.name}</Cell>
                <Cell>{date(t.created_at)}</Cell>
                <Cell>{t.expires_at ? date(t.expires_at) : "不过期"}</Cell>
                <Cell>
                  <ConfirmAction
                    label="撤销令牌"
                    description="撤销后，使用该令牌的 CLI 将无法继续认证。"
                    action={() => api.revokePersonalAccessToken(t.id)}
                  />
                </Cell>
              </Row>
            ))}
          </DataTable>
        )}
      </MemberList>
    </>
  );
}
