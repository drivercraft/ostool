CREATE TABLE ota_image_chunks (
    sha256 TEXT NOT NULL REFERENCES ota_images(sha256) ON DELETE CASCADE,
    chunk_index BIGINT NOT NULL,
    content BLOB NOT NULL,
    PRIMARY KEY (sha256, chunk_index)
);

-- Split existing images into 256 KiB chunks before retiring the inline blob.
WITH RECURSIVE chunks(sha256, i, size) AS (
    SELECT sha256, 0, length(content) FROM ota_images
    UNION ALL
    SELECT sha256, i + 1, size FROM chunks WHERE (i + 1) * 262144 < size
)
INSERT INTO ota_image_chunks (sha256, chunk_index, content)
SELECT chunks.sha256, i, substr(content, i * 262144 + 1, 262144)
FROM chunks JOIN ota_images USING (sha256);
ALTER TABLE ota_images DROP COLUMN content;
