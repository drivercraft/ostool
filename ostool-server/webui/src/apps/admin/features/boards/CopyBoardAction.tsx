import { Copy } from "lucide-react";
import {
  Dialog,
  DialogContent,
  DialogHeader,
  DialogTitle,
  DialogDescription,
  DialogBody,
  DialogFooter,
} from "@/components/ui/dialog";
import { useState } from "react";
import { useList } from "@/api/events";
import { Button } from "@/components/ui/button";
import { SelectField } from "@/components/forms";
import type { BoardConfigResponse } from "@/types/api.generated";

export function CopyBoardAction({
  board,
  saving,
  onCopy,
}: {
  board?: BoardConfigResponse;
  saving: boolean;
  onCopy: (id: string) => void;
}) {
  const boards = useList("boards");
  const [copyOpen, setCopyOpen] = useState(false);
  const [selectedCopy, setSelectedCopy] = useState("");
  const copySources =
    board && !boards.some((b) => b.id === board.id)
      ? [board, ...boards]
      : boards;
  return (
    <>
      {" "}
      <Button
        type="button"
        variant="outline"
        disabled={saving || !copySources.length}
        onClick={() => {
          setSelectedCopy(board?.id ?? "");
          setCopyOpen(true);
        }}
      >
        <Copy />
        复制已有数据
      </Button>
      <Dialog open={copyOpen} onOpenChange={setCopyOpen}>
        <DialogContent>
          <DialogHeader>
            <DialogTitle>复制已有开发板数据</DialogTitle>
            <DialogDescription>
              {board
                ? "将使用已保存的配置新建开发板，当前未保存的修改会丢失。"
                : "复制会替换当前表单。"}
              ID 留空自动生成。串口、MAC
              和电源配置会一并复制，请确认它们属于新设备；设备认证需单独配置。
            </DialogDescription>
          </DialogHeader>
          <DialogBody>
            <SelectField
              label="已有开发板"
              value={selectedCopy}
              onValue={setSelectedCopy}
              options={[
                { value: "", label: "请选择开发板" },
                ...copySources.map((b) => ({
                  value: b.id,
                  label: `${b.id} · ${b.board_type}`,
                })),
              ]}
            />
          </DialogBody>
          <DialogFooter>
            <Button
              type="button"
              variant="outline"
              onClick={() => setCopyOpen(false)}
            >
              取消
            </Button>
            <Button
              type="button"
              disabled={!copySources.some((b) => b.id === selectedCopy)}
              onClick={() => {
                onCopy(selectedCopy);
                setCopyOpen(false);
              }}
            >
              {board ? "复制并新建" : "复制到当前表单"}
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
    </>
  );
}
