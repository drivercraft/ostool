-- Refuse inconsistent legacy rows. Operators must repair them from a verified
-- backup or correct the references before retrying the migration.
DO $$
DECLARE invalid_key TEXT;
BEGIN
    SELECT name INTO invalid_key FROM dtb_records
    WHERE size <> octet_length(content) OR sha256 IS NULL OR length(sha256) <> 64 LIMIT 1;
    IF FOUND THEN
        RAISE EXCEPTION 'Invalid DTB metadata for %. Restore the DTB and its size/hash before retrying.', invalid_key;
    END IF;
    SELECT id INTO invalid_key FROM board_records b
    WHERE (payload->>'id') IS DISTINCT FROM id OR board_type IS NULL OR
        (boot_kind = 'uboot' AND payload#>>'{boot,dtb_name}' IS NOT NULL AND
         NOT EXISTS (SELECT 1 FROM dtb_records d WHERE d.name = b.payload#>>'{boot,dtb_name}'))
    LIMIT 1;
    IF FOUND THEN
        RAISE EXCEPTION 'Invalid board %. Check payload id, board_type and referenced DTB before retrying.', invalid_key;
    END IF;
END $$;

ALTER TABLE dtb_records ALTER COLUMN sha256 SET NOT NULL,
    ADD CHECK (size = octet_length(content)), ADD CHECK (length(sha256) = 64);
ALTER TABLE board_records ALTER COLUMN board_type SET NOT NULL,
    ADD CHECK ((payload->>'id') IS NOT DISTINCT FROM id),
    ADD COLUMN dtb_name TEXT GENERATED ALWAYS AS (
        CASE WHEN payload#>>'{boot,kind}' = 'uboot' THEN payload#>>'{boot,dtb_name}' END
    ) STORED REFERENCES dtb_records(name) DEFERRABLE INITIALLY DEFERRED;
CREATE INDEX board_records_dtb ON board_records(dtb_name);
