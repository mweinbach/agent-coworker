use std::collections::HashMap;
use std::time::Duration;

use cowork_config::{CachedModelDiscoveryModel, CachedModelReasoning};
use cowork_inference::ProviderTransportError;
use reqwest::header::{ACCEPT, HeaderMap, HeaderValue};
use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::bedrock::auth::{
    BedrockAuthConfig, BedrockAuthMethod, is_valid_bedrock_bearer_endpoint_url,
    sign_bedrock_request,
};
use crate::sse::{MAX_ERROR_BODY_BYTES, read_body_capped, read_body_limited};

const DISCOVERY_TIMEOUT_SECS: u64 = 10;
const MAX_DISCOVERY_BODY_BYTES: usize = 16 * 1024 * 1024;

/// Claude thinking efforts by family + version (shared with request building), so new
/// releases such as `claude-haiku-5-5` / `claude-mythos-5` are detected and `none` / `xhigh`
/// are only advertised where the model accepts them.
fn bedrock_claude_discovery_reasoning(model_id: &str) -> Option<CachedModelReasoning> {
    let efforts = crate::bedrock::bedrock_claude_reasoning_efforts(model_id.trim())?;
    Some(CachedModelReasoning {
        default_effort: Some("high".to_string()),
        available_efforts: Some(efforts.into_iter().map(str::to_string).collect()),
    })
}

pub fn compute_bedrock_auth_fingerprint(auth: &BedrockAuthConfig) -> String {
    let mut hasher = Sha256::new();
    hasher.update(auth.method_id.as_bytes());
    hasher.update(b"\n");
    hasher.update(auth.source.as_bytes());
    hasher.update(b"\n");
    hasher.update(auth.region.as_bytes());
    hasher.update(b"\n");
    match &auth.auth {
        BedrockAuthMethod::BearerToken { token } => {
            hasher.update(b"bearer\n");
            hasher.update(token.as_bytes());
            hasher.update(b"\n");
        }
        BedrockAuthMethod::SigV4 {
            access_key_id,
            session_token,
            ..
        } => {
            hasher.update(access_key_id.as_bytes());
            hasher.update(b"\n");
            hasher.update(if session_token.is_some() {
                &b"session\n"[..]
            } else {
                &b"nosession\n"[..]
            });
        }
    }
    data_encoding::HEXLOWER.encode(&hasher.finalize())
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FoundationModelsResponse {
    #[serde(default)]
    model_summaries: Vec<FoundationModelSummary>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FoundationModelSummary {
    #[serde(default)]
    model_id: Option<String>,
    #[serde(default)]
    model_arn: Option<String>,
    #[serde(default)]
    model_name: Option<String>,
    #[serde(default)]
    response_streaming_supported: Option<bool>,
    #[serde(default)]
    input_modalities: Vec<String>,
    #[serde(default)]
    output_modalities: Vec<String>,
    #[serde(default)]
    inference_types_supported: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct InferenceProfilesResponse {
    #[serde(default)]
    inference_profile_summaries: Vec<InferenceProfileSummary>,
    #[serde(default)]
    next_token: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct InferenceProfileModelRef {
    #[serde(default)]
    model_arn: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct InferenceProfileSummary {
    #[serde(default)]
    inference_profile_id: Option<String>,
    #[serde(default)]
    inference_profile_arn: Option<String>,
    #[serde(default)]
    inference_profile_name: Option<String>,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    models: Vec<InferenceProfileModelRef>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CustomDeploymentsResponse {
    #[serde(default)]
    model_deployment_summaries: Vec<CustomDeploymentSummary>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CustomDeploymentSummary {
    #[serde(default)]
    custom_model_deployment_arn: Option<String>,
    #[serde(default)]
    custom_model_deployment_name: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProvisionedModelsResponse {
    #[serde(default)]
    provisioned_model_summaries: Vec<ProvisionedModelSummary>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProvisionedModelSummary {
    #[serde(default)]
    provisioned_model_arn: Option<String>,
    #[serde(default)]
    provisioned_model_name: Option<String>,
    #[serde(default)]
    foundation_model_arn: Option<String>,
    #[serde(default)]
    model_arn: Option<String>,
    #[serde(default)]
    status: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ImportedModelsResponse {
    #[serde(default)]
    model_summaries: Vec<ImportedModelSummary>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ImportedModelSummary {
    #[serde(default)]
    model_arn: Option<String>,
    #[serde(default)]
    model_name: Option<String>,
    #[serde(default)]
    instruct_supported: Option<bool>,
}

fn foundation_id_from_arn(arn: &str) -> Option<&str> {
    let marker = ":foundation-model/";
    let idx = arn.find(marker)?;
    Some(&arn[idx + marker.len()..])
}

async fn signed_get_json<T: serde::de::DeserializeOwned>(
    client: &reqwest::Client,
    url: &str,
    auth: &BedrockAuthConfig,
) -> Result<T, ProviderTransportError> {
    let mut headers = HeaderMap::new();
    headers.insert(ACCEPT, HeaderValue::from_static("application/json"));
    sign_bedrock_request("GET", url, &mut headers, &[], auth)?;

    let resp = client
        .get(url)
        .headers(headers)
        .timeout(Duration::from_secs(DISCOVERY_TIMEOUT_SECS))
        .send()
        .await
        .map_err(|err| {
            ProviderTransportError::network(format!(
                "Bedrock control-plane GET {url} failed: {err}"
            ))
        })?;

    let status = resp.status();
    if !status.is_success() {
        let body = read_body_capped(resp, MAX_ERROR_BODY_BYTES).await;
        return Err(ProviderTransportError::http(
            status.as_u16(),
            format!(
                "Bedrock discovery HTTP {}: {}",
                status.as_u16(),
                body.trim()
            ),
            HashMap::new(),
        ));
    }

    let body = read_body_limited(resp, MAX_DISCOVERY_BODY_BYTES)
        .await
        .map_err(|err| {
            ProviderTransportError::protocol(format!(
                "Invalid Bedrock control-plane JSON from {url}: {err}"
            ))
        })?;
    serde_json::from_slice::<T>(&body).map_err(|err| {
        ProviderTransportError::protocol(format!(
            "Invalid Bedrock control-plane JSON from {url}: {err}"
        ))
    })
}

pub async fn discover_bedrock_models(
    client: &reqwest::Client,
    auth: &BedrockAuthConfig,
    control_plane_endpoint_override: Option<&str>,
) -> Result<Vec<CachedModelDiscoveryModel>, ProviderTransportError> {
    let base = control_plane_endpoint_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.trim_end_matches('/').to_string())
        .map(|override_url| {
            if matches!(&auth.auth, BedrockAuthMethod::BearerToken { .. })
                && !is_valid_bedrock_bearer_endpoint_url(&override_url)
            {
                return Err(ProviderTransportError::protocol(
                    "Bedrock API-key authentication is only sent over HTTPS to amazonaws.com endpoints; configure AWS SigV4 credentials to use a custom Bedrock endpoint.",
                ));
            }
            Ok(override_url)
        })
        .unwrap_or_else(|| {
            crate::bedrock::bedrock_host_region(&auth.region)
                .map(|region| format!("https://bedrock.{region}.amazonaws.com"))
        })?;

    let fm_resp: FoundationModelsResponse =
        signed_get_json(client, &format!("{base}/foundation-models"), auth).await?;

    let mut foundation_models = Vec::new();
    let mut lookup: HashMap<String, CachedModelDiscoveryModel> = HashMap::new();

    for summary in fm_resp.model_summaries {
        // Converse needs a streaming text-output model (no embedding / image generators).
        if summary.response_streaming_supported == Some(false)
            || (!summary.output_modalities.is_empty()
                && !summary
                    .output_modalities
                    .iter()
                    .any(|m| m.eq_ignore_ascii_case("TEXT")))
        {
            continue;
        }
        // Models without ON_DEMAND (e.g. inference-profile-only Claude releases) cannot be
        // invoked by model id; they stay in `lookup` so the profiles that route to them list.
        let on_demand = summary.inference_types_supported.is_empty()
            || summary
                .inference_types_supported
                .iter()
                .any(|t| t.eq_ignore_ascii_case("ON_DEMAND"));
        let Some(id) = summary
            .model_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
        else {
            continue;
        };
        let display_name = summary
            .model_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&id)
            .to_string();
        let supports_image = summary
            .input_modalities
            .iter()
            .any(|m| m.eq_ignore_ascii_case("IMAGE"));

        let reasoning = bedrock_claude_discovery_reasoning(&id);
        let entry = CachedModelDiscoveryModel {
            id: id.clone(),
            model: None,
            display_name,
            description: None,
            knowledge_cutoff: Some("Unknown".to_string()),
            supports_image_input: Some(supports_image),
            is_default: None,
            reasoning,
            runtime_options: None,
            runtime_overrides: None,
        };
        lookup.insert(id, entry.clone());
        if let Some(arn) = summary
            .model_arn
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            lookup.insert(arn.to_string(), entry.clone());
        }
        if on_demand {
            foundation_models.push(entry);
        }
    }

    let mut all_models = foundation_models;

    // System-defined (cross-region) and APPLICATION (user-created) inference profiles, each
    // paginated up to 20 pages. `ListInferenceProfiles` returns only system-defined profiles
    // unless `type=APPLICATION` is passed; application profiles are invoked by ARN.
    for profile_type in ["", "&type=APPLICATION"] {
        let mut next_tok: Option<String> = None;
        for _ in 0..20 {
            let url = match &next_tok {
                Some(tok) => format!(
                    "{base}/inference-profiles?maxResults=1000{profile_type}&nextToken={}",
                    url::form_urlencoded::byte_serialize(tok.as_bytes()).collect::<String>()
                ),
                None => format!("{base}/inference-profiles?maxResults=1000{profile_type}"),
            };
            let Ok(resp) = signed_get_json::<InferenceProfilesResponse>(client, &url, auth).await
            else {
                break;
            };
            for prof in resp.inference_profile_summaries {
                if prof.status.as_deref() != Some("ACTIVE") {
                    continue;
                }
                let profile_arn = prof
                    .inference_profile_arn
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let profile_id = prof
                    .inference_profile_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let id = if profile_type.is_empty() {
                    profile_id
                } else {
                    profile_arn.or(profile_id)
                };
                let Some(id) = id else {
                    continue;
                };
                let referenced: Vec<&CachedModelDiscoveryModel> = prof
                    .models
                    .iter()
                    .filter_map(|m| {
                        let arn = m.model_arn.as_deref()?;
                        lookup
                            .get(arn)
                            .or_else(|| foundation_id_from_arn(arn).and_then(|fid| lookup.get(fid)))
                    })
                    .collect();
                if referenced.is_empty() {
                    continue;
                }
                let supports_image = referenced
                    .iter()
                    .any(|e| e.supports_image_input == Some(true));
                let display_name = prof
                    .inference_profile_name
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(id)
                    .to_string();
                // Application profiles are invoked by ARN, which carries no model family, so the
                // request builder cannot apply thinking settings to them (like provisioned models).
                let reasoning = if profile_type.is_empty() {
                    bedrock_claude_discovery_reasoning(id)
                        .or_else(|| referenced.iter().find_map(|e| e.reasoning.clone()))
                } else {
                    None
                };
                all_models.push(CachedModelDiscoveryModel {
                    id: id.to_string(),
                    model: None,
                    display_name,
                    description: None,
                    knowledge_cutoff: Some("Unknown".to_string()),
                    supports_image_input: Some(supports_image),
                    is_default: None,
                    reasoning,
                    runtime_options: None,
                    runtime_overrides: None,
                });
            }
            next_tok = resp.next_token.filter(|s| !s.is_empty());
            if next_tok.is_none() {
                break;
            }
        }
    }

    // Custom deployments (best-effort)
    if let Ok(cd_resp) = signed_get_json::<CustomDeploymentsResponse>(
        client,
        &format!("{base}/model-customization/custom-model-deployments?maxResults=1000&statusEquals=Active"),
        auth,
    )
    .await
    {
        for cd in cd_resp.model_deployment_summaries {
            if let Some(arn) = cd
                .custom_model_deployment_arn
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let name = cd
                    .custom_model_deployment_name
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(arn)
                    .to_string();
                all_models.push(CachedModelDiscoveryModel {
                    id: arn.to_string(),
                    model: None,
                    display_name: name,
                    description: None,
                    knowledge_cutoff: Some("Unknown".to_string()),
                    supports_image_input: Some(false),
                    is_default: None,
                    reasoning: None,
                    runtime_options: None,
                    runtime_overrides: None,
                });
            }
        }
    }

    // Provisioned model throughputs (best-effort)
    if let Ok(pm_resp) = signed_get_json::<ProvisionedModelsResponse>(
        client,
        &format!("{base}/provisioned-model-throughputs?maxResults=1000"),
        auth,
    )
    .await
    {
        for pm in pm_resp.provisioned_model_summaries {
            if pm.status.as_deref() != Some("InService") {
                continue;
            }
            let Some(arn) = pm
                .provisioned_model_arn
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let ref_entry = pm
                .foundation_model_arn
                .as_deref()
                .or(pm.model_arn.as_deref())
                .and_then(|f_arn| {
                    lookup
                        .get(f_arn)
                        .or_else(|| foundation_id_from_arn(f_arn).and_then(|fid| lookup.get(fid)))
                });
            let Some(ref_model) = ref_entry else {
                continue;
            };
            let name = pm
                .provisioned_model_name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(arn)
                .to_string();
            all_models.push(CachedModelDiscoveryModel {
                id: arn.to_string(),
                model: None,
                display_name: name,
                description: None,
                knowledge_cutoff: Some("Unknown".to_string()),
                supports_image_input: ref_model.supports_image_input,
                is_default: None,
                reasoning: None,
                runtime_options: None,
                runtime_overrides: None,
            });
        }
    }

    // Imported models (best-effort)
    if let Ok(im_resp) = signed_get_json::<ImportedModelsResponse>(
        client,
        &format!("{base}/imported-models?maxResults=1000"),
        auth,
    )
    .await
    {
        for im in im_resp.model_summaries {
            if im.instruct_supported == Some(false) {
                continue;
            }
            if let Some(arn) = im
                .model_arn
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let name = im
                    .model_name
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(arn)
                    .to_string();
                all_models.push(CachedModelDiscoveryModel {
                    id: arn.to_string(),
                    model: None,
                    display_name: name,
                    description: None,
                    knowledge_cutoff: Some("Unknown".to_string()),
                    supports_image_input: Some(false),
                    is_default: None,
                    reasoning: None,
                    runtime_options: None,
                    runtime_overrides: None,
                });
            }
        }
    }

    let mut deduped: HashMap<String, CachedModelDiscoveryModel> = HashMap::new();
    for model in all_models {
        deduped.insert(model.id.clone(), model);
    }
    let mut sorted: Vec<CachedModelDiscoveryModel> = deduped.into_values().collect();
    sorted.sort_by(|a, b| {
        a.display_name
            .cmp(&b.display_name)
            .then_with(|| a.id.cmp(&b.id))
    });
    Ok(sorted)
}
