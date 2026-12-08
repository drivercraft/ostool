-- Update the original default branding without replacing customized fields.
UPDATE site_settings
SET content = content || jsonb_build_object(
        'name', CASE WHEN content->>'name' = 'ostool'
            THEN 'OSTOOL 开发板共享管理平台' ELSE content->>'name' END,
        'short_name', CASE WHEN content->>'short_name' = 'ostool'
            THEN 'OSTOOL' ELSE content->>'short_name' END,
        'tagline', CASE WHEN content->>'tagline' = 'BOARD PLATFORM'
            THEN '开发板共享管理平台' ELSE content->>'tagline' END
    ),
    revision = revision + 1,
    updated_at = now()
WHERE content->>'name' = 'ostool'
   OR content->>'short_name' = 'ostool'
   OR content->>'tagline' = 'BOARD PLATFORM';
