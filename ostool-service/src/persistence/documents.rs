//! Explicitly public device documentation stored alongside board inventory.
use super::{
    Database,
    boards::{BoardStore, BoardWriteError},
};
use crate::persistence::sql;
use anyhow::ensure;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(schemars::JsonSchema, Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DeviceDocument {
    pub title: String,
    pub summary: String,
    pub description: String,
    pub image_url: String,
    pub highlights: Vec<String>,
    pub specifications: Vec<Specification>,
}
#[derive(schemars::JsonSchema, Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Specification {
    pub name: String,
    pub value: String,
}
#[derive(schemars::JsonSchema, Clone, Debug, Serialize)]
#[schemars(rename = "AdminDeviceDocumentView")]
pub struct DocumentView {
    pub board_id: String,
    pub incarnation: String,
    pub revision: i64,
    pub document: Option<DeviceDocument>,
}
#[derive(schemars::JsonSchema, Serialize)]
#[schemars(rename = "DeviceDocumentSummary")]
pub struct DocumentSummary {
    pub updated_at: chrono::DateTime<chrono::Utc>,
    pub title: String,
    pub summary: String,
    pub image_url: String,
    pub revision: i64,
}
impl DeviceDocument {
    pub fn validate(&self) -> anyhow::Result<()> {
        ensure!(
            self.title.len() <= 160
                && self.summary.len() <= 600
                && self.description.len() <= 16000
                && self.highlights.len() <= 8
                && self.specifications.len() <= 32,
            "公开文档内容超出长度限制"
        );
        ensure!(
            self.highlights
                .iter()
                .all(|v| !v.trim().is_empty() && v.len() <= 240),
            "亮点不能为空且每项最多 240 字节"
        );
        ensure!(
            self.specifications.iter().all(|v| !v.name.trim().is_empty()
                && !v.value.trim().is_empty()
                && v.name.len() <= 80
                && v.value.len() <= 400),
            "参数名称和值不能为空或超出长度限制"
        );
        ensure!(self.image_url.len() <= 2048, "图片地址过长");
        if !self.image_url.is_empty() {
            let relative = self.image_url.starts_with('/')
                && !self.image_url.starts_with("//")
                && !self.image_url.contains(['\\', '\n', '\r']);
            let https = url::Url::parse(&self.image_url).is_ok_and(|url| {
                url.scheme() == "https"
                    && url.host_str().is_some()
                    && url.username().is_empty()
                    && url.password().is_none()
            });
            ensure!(relative || https, "图片必须使用站内路径或 HTTPS 地址");
        }
        Ok(())
    }
}
impl Database {
    pub async fn device_document(&self, id: &str) -> anyhow::Result<DocumentView> {
        let (incarnation, revision, document) = self
            .query(sql::documents::DOCUMENT)
            .bind(id)
            .typed_optional::<(
                String,
                Option<i64>,
                Option<sqlx::types::Json<DeviceDocument>>,
            )>()
            .await?
            .ok_or_else(|| BoardWriteError::NotFound(id.to_owned()))?;
        Ok(DocumentView {
            board_id: id.into(),
            incarnation,
            revision: revision.unwrap_or(0),
            document: document.map(|d| d.0),
        })
    }

    pub async fn device_document_summaries(
        &self,
    ) -> anyhow::Result<BTreeMap<String, DocumentSummary>> {
        let rows = self.query(sql::documents::DOCUMENTS).fetch_all().await?;
        rows.iter()
            .map(|row| {
                Ok((
                    row.try_get("board_id")?,
                    DocumentSummary {
                        updated_at: row.try_get("updated_at")?,
                        title: row.try_get("title")?,
                        summary: row.try_get("summary")?,
                        image_url: row.try_get("image_url")?,
                        revision: row.try_get("revision")?,
                    },
                ))
            })
            .collect()
    }
    pub async fn save_device_document(
        &self,
        id: &str,
        incarnation: &str,
        revision: i64,
        document: &DeviceDocument,
    ) -> anyhow::Result<Option<i64>> {
        let mut tx = self.begin().await?;
        BoardStore::check_parent_in(&mut tx, id, incarnation).await?;
        let query = if revision == 0 {
            tx.query(sql::documents::CREATE_DOCUMENT).bind(id)
        } else {
            tx.query(sql::documents::UPDATE_DOCUMENT)
                .bind(id)
                .bind(revision)
        };
        let revision = query
            .bind(sqlx::types::Json(document))
            .scalar_optional()
            .await?;
        if revision.is_some() {
            tx.commit().await?;
        }
        Ok(revision)
    }
}
