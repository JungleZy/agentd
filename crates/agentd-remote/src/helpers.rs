use reqwest::Client;
use sha2::{Digest, Sha256};
use url::{Host, Url};
use uuid::Uuid;

use super::{RemoteError, API_PREFIX};

pub(crate) fn build_http_client() -> Result<Client, RemoteError> {
    Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .build()
        .map_err(|_| RemoteError::Transport)
}

pub(crate) fn checked_response(
    response: reqwest::Response,
) -> Result<reqwest::Response, RemoteError> {
    if response.status().is_redirection() {
        return Err(RemoteError::RedirectBlocked);
    }
    if !response.status().is_success() {
        return Err(RemoteError::HttpStatus(response.status()));
    }
    Ok(response)
}

pub(crate) fn parse_invitation(invitation: &str) -> Result<(Url, String), RemoteError> {
    let url = Url::parse(invitation).map_err(|_| RemoteError::InvalidInvitation)?;
    validate_base_url(&url)?;
    let token = url
        .fragment()
        .filter(|fragment| !fragment.is_empty())
        .ok_or(RemoteError::InvalidInvitation)?
        .to_owned();
    let mut base_url = url;
    base_url.set_fragment(None);
    Ok((base_url, token))
}

pub(crate) fn validate_base_url(url: &Url) -> Result<(), RemoteError> {
    if url.username() != "" || url.password().is_some() || url.query().is_some() {
        return Err(RemoteError::UnsafeUrl);
    }
    if url.host().is_none() {
        return Err(RemoteError::UnsafeUrl);
    }
    if url.path() != "/" && !url.path().is_empty() {
        return Err(RemoteError::UnsafeUrl);
    }
    let secure = match url.scheme() {
        "https" => true,
        "http" => false,
        _ => return Err(RemoteError::UnsupportedScheme),
    };
    if !secure {
        let is_loopback = match url.host() {
            Some(Host::Ipv4(address)) => address.is_loopback(),
            Some(Host::Ipv6(address)) => address.is_loopback(),
            Some(Host::Domain(_)) | None => false,
        };
        if !is_loopback {
            return Err(RemoteError::UnsafeUrl);
        }
    }
    Ok(())
}

pub(crate) fn api_url(base_url: &Url, path: &str) -> Result<Url, RemoteError> {
    let mut url = base_url.clone();
    url.set_path(&format!("{API_PREFIX}{path}"));
    url.set_query(None);
    url.set_fragment(None);
    Ok(url)
}

pub(crate) fn websocket_url(base_url: &Url, path: &str) -> Result<Url, RemoteError> {
    let mut url = api_url(base_url, path)?;
    let scheme = match base_url.scheme() {
        "https" => "wss",
        "http" => "ws",
        _ => return Err(RemoteError::UnsupportedScheme),
    };
    url.set_scheme(scheme).map_err(|_| RemoteError::UnsafeUrl)?;
    Ok(url)
}

pub(crate) fn validate_relative_path(path: &str) -> Result<(), RemoteError> {
    let path = std::path::Path::new(path);
    if path.is_absolute()
        || path.components().any(|component| {
            matches!(
                component,
                std::path::Component::ParentDir
                    | std::path::Component::RootDir
                    | std::path::Component::Prefix(_)
            )
        })
    {
        return Err(RemoteError::UnsafeUrl);
    }
    Ok(())
}

pub(crate) fn validate_artifact_kind(kind: &str) -> Result<(), RemoteError> {
    if kind.trim().is_empty() || kind.contains('/') {
        Err(RemoteError::UnsafeUrl)
    } else {
        Ok(())
    }
}

pub(crate) fn sha256_hex(content: &[u8]) -> String {
    Sha256::digest(content)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

pub(crate) fn project_file_url(
    base_url: &Url,
    project_id: Uuid,
    relative_path: &str,
) -> Result<Url, RemoteError> {
    validate_relative_path(relative_path)?;
    let mut url = api_url(base_url, &format!("/projects/{project_id}/files"))?;
    if relative_path.is_empty() {
        return Err(RemoteError::UnsafeUrl);
    }
    {
        let mut segments = url
            .path_segments_mut()
            .map_err(|_| RemoteError::UnsafeUrl)?;
        for segment in relative_path.split('/') {
            if segment.is_empty() || segment == "." {
                return Err(RemoteError::UnsafeUrl);
            }
            segments.push(segment);
        }
    }
    Ok(url)
}

pub(crate) fn bot_memory_note_url(
    base_url: &Url,
    bot_id: Uuid,
    topic: &str,
) -> Result<Url, RemoteError> {
    if topic.is_empty()
        || topic.len() > 128
        || topic
            .chars()
            .any(|character| character.is_control() || character == '\\')
    {
        return Err(RemoteError::UnsafeUrl);
    }
    let segments = topic.split('/').collect::<Vec<_>>();
    if !(1..=2).contains(&segments.len())
        || segments.iter().any(|segment| {
            segment.is_empty()
                || *segment == "."
                || *segment == ".."
                || segment
                    .bytes()
                    .any(|byte| !(byte.is_ascii_alphanumeric() || b"._-".contains(&byte)))
        })
    {
        return Err(RemoteError::UnsafeUrl);
    }
    let mut url = api_url(base_url, &format!("/bots/{bot_id}/memory/notes"))?;
    {
        let mut path_segments = url
            .path_segments_mut()
            .map_err(|_| RemoteError::UnsafeUrl)?;
        for segment in segments {
            path_segments.push(segment);
        }
    }
    Ok(url)
}

pub(crate) fn validate_after(after: i64) -> Result<(), RemoteError> {
    if after < 0 {
        Err(RemoteError::InvalidEventSequence)
    } else {
        Ok(())
    }
}
