//! 자료실 파일을 두는 곳. 로컬 폴더 또는 S3(AWS SDK).
//! S3는 주소(FEEDEV_S3_ENDPOINT)를 바꿔 LocalStack·MinIO 같은 로컬 대역에도 붙는다. 서버를 AWS로 옮길 때 코드를 바꾸지 않는다.

use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use aws_sdk_s3::primitives::ByteStream;

pub enum Storage {
    Local { root: PathBuf },
    S3 { client: aws_sdk_s3::Client, bucket: String, prefix: String },
}

impl Storage {
    pub fn local(root: PathBuf) -> Result<Self> {
        std::fs::create_dir_all(&root).with_context(|| format!("자료 폴더를 만들지 못했습니다: {}", root.display()))?;
        Ok(Self::Local { root })
    }

    pub async fn s3(bucket: String, prefix: String, endpoint: Option<String>) -> Result<Self> {
        if bucket.is_empty() {
            bail!("S3 버킷 이름이 필요합니다(FEEDEV_S3_BUCKET)");
        }
        // 자격 증명과 리전은 AWS SDK의 기본 순서(환경 변수, 프로필, 역할)에서 읽는다
        let shared = aws_config::load_from_env().await;
        let mut builder = aws_sdk_s3::config::Builder::from(&shared);
        if let Some(endpoint) = endpoint.filter(|e| !e.is_empty()) {
            builder = builder.endpoint_url(endpoint).force_path_style(true);
        }
        Ok(Self::S3 { client: aws_sdk_s3::Client::from_conf(builder.build()), bucket, prefix })
    }

    pub fn describe(&self) -> String {
        match self {
            Self::Local { root } => format!("로컬 폴더 {}", root.display()),
            Self::S3 { bucket, prefix, .. } => format!("S3 s3://{bucket}/{prefix}"),
        }
    }

    /// 열쇠는 서버가 만든 것만 쓴다(`<프로젝트>/<파일 번호>`). 사용자가 준 이름은 들어가지 않는다.
    pub async fn put(&self, key: &str, bytes: Vec<u8>, content_type: &str) -> Result<()> {
        match self {
            Self::Local { root } => {
                let path = root.join(key);
                if let Some(parent) = path.parent() {
                    tokio::fs::create_dir_all(parent).await?;
                }
                let tmp = path.with_extension("tmp");
                tokio::fs::write(&tmp, bytes).await?;
                tokio::fs::rename(&tmp, &path).await?;
            }
            Self::S3 { client, bucket, prefix } => {
                client.put_object().bucket(bucket).key(format!("{prefix}{key}")).content_type(content_type).body(ByteStream::from(bytes)).send().await.context("S3에 올리지 못했습니다")?;
            }
        }
        Ok(())
    }

    pub async fn get(&self, key: &str) -> Result<Vec<u8>> {
        match self {
            Self::Local { root } => Ok(tokio::fs::read(root.join(key)).await?),
            Self::S3 { client, bucket, prefix } => {
                let out = client.get_object().bucket(bucket).key(format!("{prefix}{key}")).send().await.context("S3에서 읽지 못했습니다")?;
                Ok(out.body.collect().await.context("S3 내용을 받지 못했습니다")?.into_bytes().to_vec())
            }
        }
    }

    pub async fn delete(&self, key: &str) -> Result<()> {
        match self {
            Self::Local { root } => match tokio::fs::remove_file(root.join(key)).await {
                Err(err) if err.kind() != std::io::ErrorKind::NotFound => return Err(err.into()),
                _ => {}
            },
            Self::S3 { client, bucket, prefix } => {
                client.delete_object().bucket(bucket).key(format!("{prefix}{key}")).send().await.context("S3에서 지우지 못했습니다")?;
            }
        }
        Ok(())
    }
}
