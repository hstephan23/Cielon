use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::{HostError, HostResult};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MachineSize {
    Small,
    Default,
    Large,
    Xlarge,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MachineProfile {
    pub size: MachineSize,
    pub vcpus: u32,
    pub memory_mib: u32,
    pub disk_gib: u32,
    pub credit_multiplier: f64,
    pub hourly_usd: f64,
}

impl MachineSize {
    pub fn parse(raw: &str) -> HostResult<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "small" => Ok(Self::Small),
            "default" => Ok(Self::Default),
            "large" => Ok(Self::Large),
            "xlarge" => Ok(Self::Xlarge),
            other => Err(HostError::bad_request(
                "invalid_machine",
                format!("Unknown machine size '{other}'"),
            )),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Small => "small",
            Self::Default => "default",
            Self::Large => "large",
            Self::Xlarge => "xlarge",
        }
    }

    pub fn profile(self) -> MachineProfile {
        // Matches MACHINES in edge/src/cloud/policy.ts with Firecracker-friendly memory sizes.
        match self {
            Self::Small => MachineProfile {
                size: self,
                vcpus: 2,
                memory_mib: 4_096,
                disk_gib: 52,
                credit_multiplier: 0.5,
                hourly_usd: 0.048,
            },
            Self::Default => MachineProfile {
                size: self,
                vcpus: 4,
                memory_mib: 8_192,
                disk_gib: 52,
                credit_multiplier: 1.0,
                hourly_usd: 0.096,
            },
            Self::Large => MachineProfile {
                size: self,
                vcpus: 8,
                memory_mib: 16_384,
                disk_gib: 112,
                credit_multiplier: 2.0,
                hourly_usd: 0.192,
            },
            Self::Xlarge => MachineProfile {
                size: self,
                vcpus: 16,
                memory_mib: 32_768,
                disk_gib: 252,
                credit_multiplier: 50.0 / 9.0,
                hourly_usd: 0.384,
            },
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SandboxState {
    Provisioning,
    Ready,
    Stopping,
    Stopped,
    Error,
    Deleted,
}

impl SandboxState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Provisioning => "provisioning",
            Self::Ready => "ready",
            Self::Stopping => "stopping",
            Self::Stopped => "stopped",
            Self::Error => "error",
            Self::Deleted => "deleted",
        }
    }

    pub fn parse(raw: &str) -> Self {
        match raw {
            "provisioning" => Self::Provisioning,
            "ready" => Self::Ready,
            "stopping" => Self::Stopping,
            "stopped" => Self::Stopped,
            "error" => Self::Error,
            "deleted" => Self::Deleted,
            _ => Self::Error,
        }
    }
}

/// Deterministic network allocation for a microVM slot (`172.24.0.0/16` split into `/30`s).
/// Slot `n` (0..16380) maps to:
/// - network: `172.24.{hi}.{lo}`
/// - host IP: `172.24.{hi}.{lo + 1}`
/// - guest IP: `172.24.{hi}.{lo + 2}`
/// - TAP name: `fc{n}`
/// - guest MAC: `06:00:ac:18:{hi:02x}:{lo + 2:02x}`
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlotNetwork {
    pub slot: u32,
    pub tap_name: String,
    pub host_ip: String,
    pub guest_ip: String,
    pub guest_mac: String,
    pub netmask: &'static str,
    pub cidr: String,
}

pub const MAX_NETWORK_SLOTS: u32 = 16_000;

pub fn slot_network(slot: u32) -> HostResult<SlotNetwork> {
    if slot >= MAX_NETWORK_SLOTS {
        return Err(HostError::capacity(
            "Exhausted microVM network /30 slot table",
        ));
    }
    let base = slot * 4;
    let hi = (base >> 8) & 0xff;
    let lo = base & 0xff;
    let host_ip = format!("172.24.{hi}.{}", lo + 1);
    let guest_ip = format!("172.24.{hi}.{}", lo + 2);
    let guest_mac = format!("06:00:ac:18:{hi:02x}:{:02x}", lo + 2);
    Ok(SlotNetwork {
        slot,
        tap_name: format!("fc{slot}"),
        cidr: format!("{host_ip}/30"),
        host_ip,
        guest_ip,
        guest_mac,
        netmask: "255.255.255.252",
    })
}

/// Deterministic sandbox identifier derived from `idempotencyKey`, mirroring
/// `gcpInstanceName` in `edge/src/cloud/providers/gcp.ts`.
pub fn sandbox_id_for_key(idempotency_key: &str) -> String {
    let digest = Sha256::digest(idempotency_key.as_bytes());
    let hex_str = hex::encode(digest);
    format!("mvm-{}", &hex_str[..24])
}

pub fn validate_sandbox_id(id: &str) -> HostResult<()> {
    let valid = !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    if !valid {
        return Err(HostError::bad_request(
            "invalid_sandbox_id",
            format!("Invalid sandbox id '{id}'"),
        ));
    }
    Ok(())
}

#[derive(Debug, Clone)]
pub struct SandboxRecord {
    pub id: String,
    pub idempotency_key: String,
    pub machine: MachineSize,
    pub state: SandboxState,
    pub slot: u32,
    pub tap_name: String,
    pub host_ip: String,
    pub guest_ip: String,
    pub guest_mac: String,
    pub rootfs_path: String,
    pub snapshot_dir: String,
    pub has_snapshot: bool,
    pub pid: Option<u32>,
    pub pid_identity: Option<String>,
    pub env_file_b64: Option<String>,
    pub created_at_ms: i64,
    pub stopped_at_ms: Option<i64>,
    pub updated_at_ms: i64,
    pub error: Option<String>,
}

impl SandboxRecord {
    pub fn network(&self) -> SlotNetwork {
        SlotNetwork {
            slot: self.slot,
            tap_name: self.tap_name.clone(),
            host_ip: self.host_ip.clone(),
            guest_ip: self.guest_ip.clone(),
            guest_mac: self.guest_mac.clone(),
            netmask: "255.255.255.252",
            cidr: format!("{}/30", self.host_ip),
        }
    }
}

#[derive(Debug, Clone)]
pub struct RunInterval {
    pub machine: MachineSize,
    pub started_at_ms: i64,
    pub stopped_at_ms: Option<i64>,
}

// ── HTTP API DTOs ───────────────────────────────────────────────────────────

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateSandboxRequest {
    pub idempotency_key: String,
    pub machine: String,
    pub env_file_b64: String,
    #[serde(default)]
    pub template: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateSandboxResponse {
    pub sandbox_id: String,
    pub state: SandboxState,
    pub machine: MachineSize,
    pub created_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SandboxInfoResponse {
    pub sandbox_id: String,
    pub state: SandboxState,
    pub machine: MachineSize,
    pub created_at: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stopped_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub has_snapshot: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResumeSandboxRequest {
    #[serde(default)]
    pub machine: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActionResponse {
    pub sandbox_id: String,
    pub state: SandboxState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stopped_at: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeleteResponse {
    pub sandbox_id: String,
    pub deleted: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClearBootstrapResponse {
    pub sandbox_id: String,
    pub cleared: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageResponse {
    pub seconds: u64,
    pub dollars: f64,
    pub machine: MachineSize,
    pub running: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListedSandboxDto {
    pub sandbox_id: String,
    pub state: SandboxState,
    pub machine: MachineSize,
    pub created_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListSandboxesResponse {
    pub sandboxes: Vec<ListedSandboxDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostStatusResponse {
    pub ok: bool,
    pub host_id: String,
    pub backend: String,
    pub storage: String,
    pub running_vms: usize,
    pub suspended_vms: usize,
    pub total_vms: usize,
    pub allocated_vcpus: u32,
    pub max_vcpus: u32,
    pub allocated_memory_mib: u32,
    pub max_memory_mib: u32,
    pub max_running_vms: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HealthResponse {
    pub ok: bool,
    pub host_id: String,
    pub running_vms: usize,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deterministic_sandbox_id_and_network_slots() {
        let a = sandbox_id_for_key("cloud-abc-g1");
        let b = sandbox_id_for_key("cloud-abc-g1");
        let c = sandbox_id_for_key("cloud-abc-g2");
        assert_eq!(a, b);
        assert_ne!(a, c);
        assert!(a.starts_with("mvm-"));
        assert_eq!(a.len(), 28);
        assert!(validate_sandbox_id(&a).is_ok());

        let s0 = slot_network(0).unwrap();
        assert_eq!(s0.tap_name, "fc0");
        assert_eq!(s0.host_ip, "172.24.0.1");
        assert_eq!(s0.guest_ip, "172.24.0.2");
        assert_eq!(s0.guest_mac, "06:00:ac:18:00:02");

        let s64 = slot_network(64).unwrap();
        assert_eq!(s64.host_ip, "172.24.1.1");
        assert_eq!(s64.guest_ip, "172.24.1.2");
        assert_eq!(s64.guest_mac, "06:00:ac:18:01:02");
    }
}
