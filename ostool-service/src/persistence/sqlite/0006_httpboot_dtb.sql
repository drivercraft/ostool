DROP INDEX board_records_dtb;
ALTER TABLE board_records DROP COLUMN dtb_name;
ALTER TABLE board_records ADD COLUMN dtb_name TEXT GENERATED ALWAYS AS (
    CASE WHEN json_extract(payload,'$.boot.kind') IN ('uboot','httpboot')
        THEN json_extract(payload,'$.boot.dtb_name') END
) VIRTUAL REFERENCES dtb_records(name) DEFERRABLE INITIALLY DEFERRED;
CREATE INDEX board_records_dtb ON board_records(dtb_name);
