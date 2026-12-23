CREATE TABLE ota_image_chunks (
    sha256 TEXT NOT NULL REFERENCES ota_images(sha256) ON DELETE CASCADE,
    chunk_index BIGINT NOT NULL,
    content BYTEA NOT NULL,
    PRIMARY KEY (sha256, chunk_index)
);

-- Split existing images into 256 KiB chunks before retiring the inline blob.
INSERT INTO ota_image_chunks (sha256, chunk_index, content)
SELECT sha256, i, substr(content, i * 262144 + 1, 262144)
FROM ota_images CROSS JOIN LATERAL generate_series(0, (length(content) - 1) / 262144) AS i;
ALTER TABLE ota_images DROP COLUMN content;
