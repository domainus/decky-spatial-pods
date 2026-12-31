import { useCallback, useEffect, useRef, useState } from "react";
import {
  ButtonItem,
  DropdownItem,
  PanelSection,
  PanelSectionRow,
  Router,
  SliderField,
  ToggleField,
  staticClasses,
} from "@decky/ui";
import {
  addEventListener,
  callable,
  definePlugin,
  openFilePicker,
  removeEventListener,
  toaster,
} from "@decky/api";
import { FaHeadphones } from "react-icons/fa";

type SpatialMode = "off" | "static" | "head_tracked";
type TrackingAnchor = "fixed_screen" | "auto_recenter";
type ImuSourceMode = "auto" | "magic_pods" | "direct_l2cap" | "open_track";
type RecenterHotkey = "off" | "l1_r1_l3" | "l1_r1_r3" | "select_r3";

interface DaemonConfig {
  mode: SpatialMode;
  hrtf_profile: string;
  anchor: TrackingAnchor;
  smart_auto_recenter: boolean;
  auto_recenter_delay_secs: number;
  auto_recenter_secs: number;
  tracking_gain: number;
  speaker_radius: number;
  stage_width_deg: number;
  lr_balance_db: number;
  bass_boost_db: number;
  room_ambience: number;
  horizon_lock: boolean;
  handheld_screen_lock: boolean;
  recenter_hotkey: RecenterHotkey;
  invert_yaw: boolean;
  invert_pitch: boolean;
  imu_source: ImuSourceMode;
  opentrack_port: number;
  auto_activate_on_airpods: boolean;
  pause_on_ear_remove: boolean;
  target_sink: string | null;
}

interface HrtfProfile {
  id: string;
  name: string;
  path: string;
  builtin: boolean;
}

interface CodecOption {
  id: string;
  label: string;
}

interface ActiveDevice {
  name: string;
  address: string;
  vendor: number;
  model: number;
  connected: boolean;
  in_ear: boolean | null;
  ear_status: string | null;
  supports_head_tracking: boolean;
  magicpods_head_tracking_api: boolean;
  bluetooth_codec: string | null;
  bluetooth_codec_options: CodecOption[];
  source: string;
}

interface PoseTelemetry {
  yaw_deg: number;
  pitch_deg: number;
  roll_deg: number;
  calibrated: boolean;
  recentering: boolean;
  packets_per_sec: number;
}

interface DaemonStatus {
  config: DaemonConfig;
  pipewire_active: boolean;
  pipewire_node_id: number;
  bypass_reason: string | null;
  target_sink: string | null;
  magicpods_connected: boolean;
  active_imu_source: string;
  deck_imu_available: boolean;
  deck_imu_active: boolean;
  recenter_seq: number;
  active_device: ActiveDevice | null;
  pose: PoseTelemetry;
  profiles: HrtfProfile[];
  last_error: string | null;
}

interface StatusResponse {
  ok: boolean;
  status?: DaemonStatus;
  error?: string;
  home_dir?: string;
  runtime?: "millennium" | "decky";
  plugin_version?: string;
  use_per_device?: boolean;
  active_device_mac?: string | null;
  active_device_name?: string | null;
  use_per_game?: boolean;
  active_app_id?: string | null;
  bluez?: {
    apple_device_id_configured: boolean;
    config_path: string;
  };
  magicpods_env?: {
    plugin_installed: boolean;
    core_binary_present: boolean;
    stock_backup_present: boolean;
    head_tracking_patched?: boolean;
    auto_switch_patched?: boolean;
    patch_overwritten?: boolean;
    core_path?: string | null;
  };
}

interface UpdateInfo {
  ok: boolean;
  runtime?: string;
  current_version?: string;
  latest_version?: string;
  tag_name?: string;
  update_available?: boolean;
  can_auto_update?: boolean;
  release_url?: string;
  asset_name?: string;
  error?: string;
}

interface ApplyUpdateResult {
  ok: boolean;
  updated_to?: string;
  restart_hint?: string;
  error?: string;
}

interface ActionResult {
  ok: boolean;
  tag_name?: string;
  message?: string;
  error?: string;
}

interface RecenterEvent {
  event: string;
  source?: string;
  seq?: number;
}

const getStatusRpc = callable<[], StatusResponse>("get_status");
const setConfigRpc = callable<[Partial<DaemonConfig>], StatusResponse>("set_config");
const recenterRpc = callable<[], StatusResponse>("recenter");
const setCodecRpc = callable<[string], StatusResponse>("set_codec");
const testSweepRpc = callable<[], StatusResponse>("test_sweep");
const resetTuningRpc = callable<[], StatusResponse>("reset_tuning");
const applyPresetRpc = callable<[string], StatusResponse>("apply_preset");
const setUsePerDeviceRpc = callable<[boolean], StatusResponse>("set_use_per_device");
const importSofaRpc = callable<[string], StatusResponse>("import_sofa");
const deleteCustomSofaRpc = callable<[string], StatusResponse>("delete_custom_sofa");
const setActiveAppRpc = callable<[string | null], StatusResponse>("set_active_app");
const setUsePerGameRpc = callable<[boolean], StatusResponse>("set_use_per_game");
const restartDaemonRpc = callable<[], StatusResponse>("restart_daemon");
const checkUpdateRpc = callable<[boolean], UpdateInfo>("check_update");
const applyUpdateRpc = callable<[], ApplyUpdateResult>("apply_update");
const installMagicPodsCoreRpc = callable<[], ActionResult>("install_magicpods_core");
const enableAppleDeviceIdRpc = callable<[], ActionResult>("enable_apple_device_id");

const MODE_OPTIONS: Array<{ data: SpatialMode; label: string }> = [
  { data: "off", label: "Off (Direct Stereo)" },
  { data: "static", label: "Static Spatial (Virtual 7.1)" },
  { data: "head_tracked", label: "Head-Tracked Spatial (7.1 + IMU)" },
];

const IMU_SOURCE_OPTIONS: Array<{ data: ImuSourceMode; label: string }> = [
  { data: "auto", label: "Auto (MagicPodsCore → Direct L2CAP)" },
  { data: "magic_pods", label: "MagicPodsCore IMU Socket" },
  { data: "direct_l2cap", label: "Direct AirPods L2CAP (Standalone)" },
  { data: "open_track", label: "OpenTrack UDP (:4242)" },
];

const HOTKEY_OPTIONS: Array<{ data: RecenterHotkey; label: string }> = [
  { data: "l1_r1_l3", label: "L1 + R1 + L3" },
  { data: "l1_r1_r3", label: "L1 + R1 + R3" },
  { data: "select_r3", label: "Select + R3" },
  { data: "off", label: "Disabled" },
];

function getRunningAppId(): string | null {
  try {
    const app = Router.MainRunningApp;
    return app?.appid ? String(app.appid) : null;
  } catch {
    return null;
  }
}

function formatBypassReason(reason: string | null | undefined): string {
  if (reason === "disconnected") return "Bypassed (AirPods disconnected)";
  if (reason === "yielded") return "Bypassed (Audio on another device)";
  if (reason === "not_worn") return "Bypassed (Earbuds removed)";
  if (reason === "voice_call") return "Bypassed (Voice call active)";
  return "Bypassed";
}

function formatEarStatus(status: string | null | undefined): string | null {
  if (status === "worn") return "In ear";
  if (status === "partially_worn") return "One earbud in";
  if (status === "not_worn") return "Removed";
  return null;
}

function describeCodecLatency(codecId: string | null | undefined): string {
  if (!codecId) return "Unknown";
  const low = codecId.toLowerCase();
  if (low.includes("sbc_xq")) return "SBC-XQ · Low Latency (~60–90 ms)";
  if (low.includes("aac")) return "AAC · Standard (~150–220 ms)";
  if (low.includes("aptx_ll")) return "aptX LL · Ultra-Low Latency";
  if (low.includes("ldac")) return "LDAC · Hi-Res";
  if (low.includes("sbc")) return "SBC · Low Latency";
  return codecId;
}

function Content() {
  const [resp, setResp] = useState<StatusResponse | null>(null);
  const [busy, setBusy] = useState(false);
  const [updateInfo, setUpdateInfo] = useState<UpdateInfo | null>(null);
  const [checkingUpdate, setCheckingUpdate] = useState(false);
  const [updating, setUpdating] = useState(false);
  const [updateMsg, setUpdateMsg] = useState<string | null>(null);
  const [installingMp, setInstallingMp] = useState(false);
  const [enablingBluez, setEnablingBluez] = useState(false);
  const [mpMsg, setMpMsg] = useState<string | null>(null);
  const debounceRef = useRef<number | null>(null);

  const refresh = useCallback(async () => {
    if (debounceRef.current !== null) {
      return;
    }
    try {
      const data = await getStatusRpc();
      if (debounceRef.current === null) {
        setResp(data);
      }
    } catch (err) {
      setResp({ ok: false, error: String(err) });
    }
  }, []);

  useEffect(() => {
    const appId = getRunningAppId();
    void setActiveAppRpc(appId).finally(() => refresh());
    void checkUpdateRpc(false)
      .then((info) => setUpdateInfo(info))
      .catch(() => {});

    const timer = window.setInterval(() => {
      void refresh();
    }, 1000);
    return () => {
      window.clearInterval(timer);
      if (debounceRef.current !== null) {
        window.clearTimeout(debounceRef.current);
      }
    };
  }, [refresh]);

  const updateConfig = useCallback(async (patch: Partial<DaemonConfig>) => {
    setBusy(true);
    try {
      const next = await setConfigRpc(patch);
      setResp(next);
    } finally {
      setBusy(false);
    }
  }, []);

  const updateSliderConfig = useCallback((patch: Partial<DaemonConfig>) => {
    setResp((prev) =>
      prev?.status
        ? {
            ...prev,
            status: {
              ...prev.status,
              config: { ...prev.status.config, ...patch },
            },
          }
        : prev
    );
    if (debounceRef.current !== null) {
      window.clearTimeout(debounceRef.current);
    }
    debounceRef.current = window.setTimeout(() => {
      debounceRef.current = null;
      void setConfigRpc(patch).then((next) => setResp(next));
    }, 120);
  }, []);

  const switchCodec = useCallback(async (profile: string) => {
    setBusy(true);
    try {
      const next = await setCodecRpc(profile);
      setResp(next);
    } finally {
      setBusy(false);
    }
  }, []);

  const runSpeakerTest = useCallback(async () => {
    setBusy(true);
    try {
      const next = await testSweepRpc();
      setResp(next);
      if (next.ok) {
        try {
          toaster.toast({
            title: "SpatialPods",
            body: "Playing 7.1 speaker sweep (FL → FC → FR → SR → RR → RL → SL)",
            duration: 3000,
          });
        } catch {
          // Ignore toast failures outside overlay.
        }
      }
    } finally {
      setBusy(false);
    }
  }, []);

  const handleImportSofa = useCallback(async () => {
    try {
      const picked = await openFilePicker(
        0 as never,
        resp?.home_dir || "/home/deck",
        true,
        false,
        undefined,
        ["sofa"]
      );
      const filePath = picked?.realpath || picked?.path;
      if (!filePath) return;
      setBusy(true);
      try {
        const next = await importSofaRpc(filePath);
        setResp(next);
        if (next.ok) {
          toaster.toast({
            title: "SpatialPods",
            body: "Imported custom .sofa HRTF profile",
            duration: 2000,
          });
        }
      } finally {
        setBusy(false);
      }
    } catch {
      // User cancelled file picker.
    }
  }, []);

  const handleCheckUpdate = useCallback(async (force: boolean) => {
    setCheckingUpdate(true);
    setUpdateMsg(null);
    try {
      const info = await checkUpdateRpc(force);
      setUpdateInfo(info);
      if (!info.ok) {
        setUpdateMsg(info.error || "Update check failed");
      } else if (!info.update_available) {
        setUpdateMsg(`Up to date (v${info.current_version})`);
      }
    } catch (err) {
      setUpdateMsg(String(err));
    } finally {
      setCheckingUpdate(false);
    }
  }, []);

  const handleApplyUpdate = useCallback(async () => {
    setUpdating(true);
    setUpdateMsg("Downloading and verifying release…");
    try {
      const res = await applyUpdateRpc();
      if (res.ok) {
        const msg = res.restart_hint || `Updated to v${res.updated_to}`;
        setUpdateMsg(msg);
        setUpdateInfo((prev) =>
          prev
            ? {
                ...prev,
                current_version: res.updated_to ?? prev.latest_version,
                update_available: false,
              }
            : prev
        );
        try {
          toaster.toast({
            title: "SpatialPods Updated",
            body: msg,
            duration: 4000,
          });
        } catch {
          // ignore
        }
      } else {
        const errMsg = res.error || "Update failed";
        setUpdateMsg(errMsg);
        try {
          toaster.toast({
            title: "SpatialPods Update Failed",
            body: errMsg,
            duration: 5000,
          });
        } catch {
          // ignore
        }
      }
    } catch (err) {
      const errMsg = String(err);
      setUpdateMsg(errMsg);
      try {
        toaster.toast({
          title: "SpatialPods Update Failed",
          body: errMsg,
          duration: 5000,
        });
      } catch {
        // ignore
      }
    } finally {
      setUpdating(false);
    }
  }, []);

  const handleInstallMagicPodsCore = useCallback(async () => {
    setInstallingMp(true);
    setMpMsg("Downloading & verifying patched MagicPodsCore…");
    try {
      const res = await installMagicPodsCoreRpc();
      const msg = res.ok
        ? res.message || `Installed patched MagicPodsCore (${res.tag_name ?? "latest"})`
        : res.error || "MagicPodsCore install failed";
      setMpMsg(msg);
      if (res.ok) {
        try {
          toaster.toast({
            title: "MagicPodsCore Installed",
            body: msg,
            duration: 4500,
          });
        } catch {
          // ignore
        }
        window.setTimeout(() => void refresh(), 2000);
      }
    } catch (err) {
      setMpMsg(String(err));
    } finally {
      setInstallingMp(false);
    }
  }, [refresh]);

  const handleEnableAppleDeviceId = useCallback(async () => {
    setEnablingBluez(true);
    setMpMsg("Configuring Apple DeviceID (004C) in BlueZ…");
    try {
      const res = await enableAppleDeviceIdRpc();
      const msg = res.ok
        ? res.message || "Configured Apple DeviceID (004C). Re-pair AirPods once."
        : res.error || "Failed to configure BlueZ DeviceID";
      setMpMsg(msg);
      if (res.ok) {
        try {
          toaster.toast({
            title: "Apple Multipoint Enabled",
            body: msg,
            duration: 5000,
          });
        } catch {
          // ignore
        }
        window.setTimeout(() => void refresh(), 1500);
      }
    } catch (err) {
      setMpMsg(String(err));
    } finally {
      setEnablingBluez(false);
    }
  }, [refresh]);

  const st = resp?.status;
  const cfg = st?.config;
  const dev = st?.active_device;
  const mode: SpatialMode = cfg?.mode ?? "off";
  const selectedProfile = (st?.profiles ?? []).find((p) => p.id === cfg?.hrtf_profile);

  const profileOptions = (st?.profiles ?? []).map((p) => ({
    data: p.id,
    label: p.builtin ? p.name : `${p.name} (Custom)`,
  }));

  const codecOptions = (dev?.bluetooth_codec_options ?? []).map((c) => ({
    data: c.id,
    label: c.label,
  }));
  const sbcXqOpt = dev?.bluetooth_codec_options?.find((c) =>
    c.id.toLowerCase().includes("sbc_xq")
  );
  const aacOpt = dev?.bluetooth_codec_options?.find((c) =>
    c.id.toLowerCase().includes("aac")
  );
  const isSbcXq = Boolean(dev?.bluetooth_codec?.toLowerCase().includes("sbc_xq"));
  const earLabel = formatEarStatus(dev?.ear_status);

  const mpEnv = resp?.magicpods_env;
  const mpPatched = Boolean(
    dev?.magicpods_head_tracking_api || mpEnv?.head_tracking_patched
  );
  const mpAutoSwitchPatched = Boolean(mpEnv?.auto_switch_patched);
  const mpOverwritten = Boolean(mpEnv?.patch_overwritten && !mpPatched);
  const mpInstalled = Boolean(mpEnv?.plugin_installed || st?.magicpods_connected);

  return (
    <>
      {updateInfo?.update_available && (
        <PanelSection title="Update Available">
          <PanelSectionRow>
            <div
              style={{
                fontSize: "12px",
                padding: "8px 10px",
                borderRadius: "6px",
                background: "rgba(56, 189, 248, 0.14)",
                border: "1px solid rgba(56, 189, 248, 0.42)",
                display: "flex",
                flexDirection: "column",
                gap: "4px",
              }}
            >
              <div style={{ fontWeight: 600 }}>
                SpatialPods v{updateInfo.latest_version} available
              </div>
              <div style={{ opacity: 0.85 }}>
                Installed: v{updateInfo.current_version}
                {!updateInfo.can_auto_update &&
                  ` · Waiting for ${updateInfo.asset_name} release asset`}
              </div>
              {updateMsg && <div style={{ opacity: 0.9 }}>{updateMsg}</div>}
            </div>
          </PanelSectionRow>
          {updateInfo.can_auto_update && (
            <PanelSectionRow>
              <ButtonItem
                layout="below"
                disabled={updating || busy}
                onClick={() => void handleApplyUpdate()}
              >
                {updating
                  ? "Updating SpatialPods…"
                  : `Update to v${updateInfo.latest_version}`}
              </ButtonItem>
            </PanelSectionRow>
          )}
        </PanelSection>
      )}

      <PanelSection title="Device & Status">
        <PanelSectionRow>
          <div style={{ display: "flex", flexDirection: "column", gap: "4px", fontSize: "12px" }}>
            <div style={{ fontWeight: 600, fontSize: "14px" }}>
              {dev?.connected
                ? dev.name
                : st?.magicpods_connected
                ? "MagicPods Connected (No Active Headset)"
                : "Standalone Mode (PipeWire)"}
            </div>
            <div style={{ opacity: 0.8 }}>
              MagicPodsCore: {st?.magicpods_connected ? "Connected (:2020)" : "Not detected"}
              {earLabel ? ` · ${earLabel}` : ""}
            </div>
            <div style={{ opacity: 0.8 }}>
              Spatial Sink:{" "}
              {st?.pipewire_active
                ? `Active (node #${st.pipewire_node_id})`
                : formatBypassReason(st?.bypass_reason)}
            </div>
            {dev?.bluetooth_codec && (
              <div style={{ opacity: 0.8 }}>
                Codec: {describeCodecLatency(dev.bluetooth_codec)}
              </div>
            )}
            {st?.target_sink && (
              <div style={{ opacity: 0.7, wordBreak: "break-all" }}>
                Output: {st.target_sink}
              </div>
            )}
            {(resp?.error || st?.last_error) && (
              <div style={{ color: "#ff7b72", marginTop: "4px" }}>
                {st?.last_error || resp?.error}
              </div>
            )}
          </div>
        </PanelSectionRow>

        {dev?.connected && sbcXqOpt && aacOpt && (
          <PanelSectionRow>
            <ButtonItem
              layout="below"
              disabled={busy}
              onClick={() => void switchCodec(isSbcXq ? aacOpt.id : sbcXqOpt.id)}
            >
              {isSbcXq ? "Switch Codec to AAC (Standard)" : "Switch Codec to SBC-XQ (Lower Latency)"}
            </ButtonItem>
          </PanelSectionRow>
        )}

        {dev?.connected && codecOptions.length > 1 && !(sbcXqOpt && aacOpt && codecOptions.length === 2) && (
          <PanelSectionRow>
            <DropdownItem
              label="Bluetooth Codec"
              disabled={busy}
              rgOptions={codecOptions}
              selectedOption={dev.bluetooth_codec ?? codecOptions[0]?.data}
              onChange={(opt) => void switchCodec(opt.data)}
            />
          </PanelSectionRow>
        )}
      </PanelSection>

      <PanelSection title="Spatial Audio">
        <PanelSectionRow>
          <DropdownItem
            label="Mode"
            disabled={busy || !cfg}
            rgOptions={MODE_OPTIONS}
            selectedOption={mode}
            onChange={(opt) => void updateConfig({ mode: opt.data })}
          />
        </PanelSectionRow>

        {profileOptions.length > 0 && cfg && (
          <PanelSectionRow>
            <DropdownItem
              label="HRTF Profile"
              disabled={busy}
              rgOptions={profileOptions}
              selectedOption={cfg.hrtf_profile}
              onChange={(opt) => void updateConfig({ hrtf_profile: opt.data })}
            />
          </PanelSectionRow>
        )}

        {mode !== "off" && cfg && (
          <>
            <PanelSectionRow>
              <div style={{ display: "flex", gap: "6px", width: "100%" }}>
                {(
                  [
                    { id: "gaming", label: "Gaming" },
                    { id: "cinema", label: "Cinema" },
                    { id: "music", label: "Music" },
                  ] as const
                ).map((p) => (
                  <button
                    key={p.id}
                    type="button"
                    disabled={busy}
                    onClick={() => void applyPresetRpc(p.id).then((next) => setResp(next))}
                    style={{
                      flex: 1,
                      padding: "6px 8px",
                      borderRadius: "4px",
                      border: "1px solid rgba(255,255,255,0.18)",
                      background: "rgba(255,255,255,0.08)",
                      color: "#ffffff",
                      fontSize: "12px",
                      fontWeight: 600,
                      cursor: busy ? "default" : "pointer",
                      opacity: busy ? 0.5 : 1,
                    }}
                  >
                    {p.label}
                  </button>
                ))}
              </div>
            </PanelSectionRow>
            <PanelSectionRow>
              <SliderField
                label="Room Ambience"
                description="Live early room reflections (no audio dropout)"
                value={Math.round((cfg.room_ambience ?? 0.1) * 100)}
                min={0}
                max={100}
                step={5}
                showValue
                valueSuffix="%"
                onChange={(val) => updateSliderConfig({ room_ambience: val / 100 })}
              />
            </PanelSectionRow>
            <PanelSectionRow>
              <SliderField
                label="Stage Width"
                description="Front L/R virtual speaker spread"
                value={Math.round(cfg.stage_width_deg ?? 40)}
                min={25}
                max={55}
                step={1}
                showValue
                valueSuffix="°"
                onChange={(val) => updateSliderConfig({ stage_width_deg: val })}
              />
            </PanelSectionRow>
            <PanelSectionRow>
              <SliderField
                label="L/R Balance"
                description="Fine ear-fit trim (negative = Left, positive = Right)"
                value={Number((cfg.lr_balance_db ?? 0).toFixed(1))}
                min={-3.0}
                max={3.0}
                step={0.2}
                showValue
                valueSuffix=" dB"
                onChange={(val) => updateSliderConfig({ lr_balance_db: val })}
              />
            </PanelSectionRow>
            <PanelSectionRow>
              <SliderField
                label="Bass Warmth"
                description="Live low-shelf warmth EQ (compensates ear-tip seal)"
                value={Number((cfg.bass_boost_db ?? 0).toFixed(1))}
                min={-3.0}
                max={6.0}
                step={0.5}
                showValue
                valueSuffix=" dB"
                onChange={(val) => updateSliderConfig({ bass_boost_db: val })}
              />
            </PanelSectionRow>
            <PanelSectionRow>
              <ButtonItem
                layout="below"
                disabled={busy || !st?.pipewire_active}
                onClick={() => void runSpeakerTest()}
              >
                Test 7.1 Speakers (Sweep)
              </ButtonItem>
            </PanelSectionRow>
            <PanelSectionRow>
              <ButtonItem
                layout="below"
                disabled={busy}
                onClick={() => void resetTuningRpc().then((next) => setResp(next))}
              >
                Reset Audio Tuning
              </ButtonItem>
            </PanelSectionRow>
          </>
        )}

        <PanelSectionRow>
          <ButtonItem layout="below" disabled={busy} onClick={() => void handleImportSofa()}>
            Import Custom .sofa Profile…
          </ButtonItem>
        </PanelSectionRow>

        {selectedProfile && !selectedProfile.builtin && (
          <PanelSectionRow>
            <ButtonItem
              layout="below"
              disabled={busy}
              onClick={() =>
                void deleteCustomSofaRpc(selectedProfile.id).then((next) => setResp(next))
              }
            >
              Remove Custom Profile ({selectedProfile.name})
            </ButtonItem>
          </PanelSectionRow>
        )}

        {cfg && (
          <>
            <PanelSectionRow>
              <ToggleField
                label="Auto-Bypass When Disconnected"
                description="Restore TV/speakers when AirPods disconnect; resume your mode on reconnect"
                checked={cfg.auto_activate_on_airpods}
                onChange={(checked) =>
                  void updateConfig({ auto_activate_on_airpods: checked })
                }
              />
            </PanelSectionRow>
            <PanelSectionRow>
              <ToggleField
                label="Pause When Earbuds Removed"
                description="Bypass spatial sink & tracking when MagicPods detects earbuds out of ears"
                checked={cfg.pause_on_ear_remove ?? true}
                onChange={(checked) =>
                  void updateConfig({ pause_on_ear_remove: checked })
                }
              />
            </PanelSectionRow>
          </>
        )}

        <PanelSectionRow>
          <ToggleField
            label="Per-Headset Tuning"
            description={
              resp?.active_device_name
                ? `Remembering HRTF, width, balance & warmth for ${resp.active_device_name}`
                : "Save separate acoustic tuning per Bluetooth headset"
            }
            checked={resp?.use_per_device ?? true}
            onChange={(checked) =>
              void setUsePerDeviceRpc(checked).then((next) => setResp(next))
            }
          />
        </PanelSectionRow>

        <PanelSectionRow>
          <ToggleField
            label="Per-Game Profile"
            description={
              resp?.active_app_id
                ? `Saving settings for Steam App ${resp.active_app_id}`
                : "Use global profile when no game is running"
            }
            checked={Boolean(resp?.use_per_game)}
            onChange={(checked) =>
              void setUsePerGameRpc(checked).then((next) => setResp(next))
            }
          />
        </PanelSectionRow>
      </PanelSection>

      {mode === "head_tracked" && cfg && (
        <PanelSection title="Head Tracking">
          <PanelSectionRow>
            <ButtonItem
              layout="below"
              disabled={busy}
              onClick={() => void recenterRpc().then((next) => setResp(next))}
            >
              Recenter Now
            </ButtonItem>
          </PanelSectionRow>

          <PanelSectionRow>
            <div style={{ fontSize: "12px", opacity: 0.9, display: "flex", flexDirection: "column", gap: "6px", width: "100%" }}>
              {/* Visual Head-Tracking Compass Bar (-90° L to +90° R) */}
              {(() => {
                const rawYaw = st?.pose.yaw_deg ?? 0;
                // +yaw = head turned left -> marker moves left of center
                const clamped = Math.max(-90, Math.min(90, rawYaw));
                const pct = 50 - (clamped / 90) * 46;
                const rec = Boolean(st?.pose.recentering);
                return (
                  <div style={{ display: "flex", alignItems: "center", gap: "6px", width: "100%" }}>
                    <span style={{ fontSize: "10px", opacity: 0.6 }}>L</span>
                    <div
                      style={{
                        position: "relative",
                        flex: 1,
                        height: "14px",
                        borderRadius: "7px",
                        background: "rgba(255,255,255,0.08)",
                        border: "1px solid rgba(255,255,255,0.14)",
                        overflow: "hidden",
                      }}
                    >
                      <div
                        style={{
                          position: "absolute",
                          left: "50%",
                          top: "2px",
                          bottom: "2px",
                          width: "2px",
                          marginLeft: "-1px",
                          background: "rgba(255,255,255,0.32)",
                        }}
                      />
                      <div
                        style={{
                          position: "absolute",
                          top: "2px",
                          width: "10px",
                          height: "10px",
                          borderRadius: "5px",
                          left: `${pct}%`,
                          marginLeft: "-5px",
                          background: rec ? "#f59e0b" : "#38bdf8",
                          transition: "left 80ms linear",
                        }}
                      />
                    </div>
                    <span style={{ fontSize: "10px", opacity: 0.6 }}>R</span>
                  </div>
                );
              })()}
              <div>
                Pose: Yaw {st?.pose.yaw_deg.toFixed(1) ?? "0.0"}°
                {!(cfg.horizon_lock ?? true) && (
                  <>
                    {" "}· Pitch {st?.pose.pitch_deg.toFixed(1) ?? "0.0"}° · Roll{" "}
                    {st?.pose.roll_deg.toFixed(1) ?? "0.0"}°
                  </>
                )}
                {st?.pose.recentering ? " (recentering…)" : ""}
              </div>
              <div style={{ opacity: 0.75 }}>
                IMU: {st?.active_imu_source ?? "none"} (
                {st?.pose.packets_per_sec.toFixed(0) ?? "0"} Hz)
                {st?.deck_imu_active ? " · Deck IMU fused" : ""}
              </div>
            </div>
          </PanelSectionRow>

          <PanelSectionRow>
            <DropdownItem
              label="Recenter Hotkey"
              description="Works in-game without opening Quick Access"
              rgOptions={HOTKEY_OPTIONS}
              selectedOption={cfg.recenter_hotkey ?? "l1_r1_l3"}
              onChange={(opt) => void updateConfig({ recenter_hotkey: opt.data })}
            />
          </PanelSectionRow>

          <PanelSectionRow>
            <ToggleField
              label="Smart Auto-Recenter"
              description="Locks during quick glances; glides to center when you settle at a new angle"
              checked={cfg.smart_auto_recenter ?? cfg.anchor === "auto_recenter"}
              onChange={(checked) => void updateConfig({ smart_auto_recenter: checked })}
            />
          </PanelSectionRow>

          {(cfg.smart_auto_recenter ?? cfg.anchor === "auto_recenter") && (
            <>
              <PanelSectionRow>
                <SliderField
                  label="Hold-Still Delay"
                  description="Seconds held steady before recentering starts"
                  value={cfg.auto_recenter_delay_secs ?? 3.0}
                  min={1.0}
                  max={8.0}
                  step={0.5}
                  showValue
                  valueSuffix="s"
                  onChange={(val) => updateSliderConfig({ auto_recenter_delay_secs: val })}
                />
              </PanelSectionRow>
              <PanelSectionRow>
                <SliderField
                  label="Recenter Glide"
                  description="How smoothly the soundstage glides to your new gaze"
                  value={cfg.auto_recenter_secs ?? 4.0}
                  min={1.5}
                  max={12.0}
                  step={0.5}
                  showValue
                  valueSuffix="s"
                  onChange={(val) => updateSliderConfig({ auto_recenter_secs: val })}
                />
              </PanelSectionRow>
            </>
          )}

          <PanelSectionRow>
            <SliderField
              label="Tracking Intensity"
              value={cfg.tracking_gain}
              min={0.5}
              max={1.5}
              step={0.1}
              showValue
              onChange={(val) => updateSliderConfig({ tracking_gain: val })}
            />
          </PanelSectionRow>

          <PanelSectionRow>
            <ToggleField
              label="Horizon Lock (Yaw Only)"
              description="Keep the 7.1 stage level; turn off for full 3-DOF pitch/roll"
              checked={cfg.horizon_lock ?? true}
              onChange={(checked) => void updateConfig({ horizon_lock: checked })}
            />
          </PanelSectionRow>

          {st?.deck_imu_available && (
            <PanelSectionRow>
              <ToggleField
                label="Handheld Screen Lock (Deck IMU)"
                description="Fuse Steam Deck gyro so turning in a chair keeps audio locked to the handheld screen"
                checked={cfg.handheld_screen_lock ?? true}
                onChange={(checked) => void updateConfig({ handheld_screen_lock: checked })}
              />
            </PanelSectionRow>
          )}

          <PanelSectionRow>
            <DropdownItem
              label="IMU Source"
              rgOptions={IMU_SOURCE_OPTIONS}
              selectedOption={cfg.imu_source}
              onChange={(opt) => void updateConfig({ imu_source: opt.data })}
            />
          </PanelSectionRow>

          <PanelSectionRow>
            <ToggleField
              label="Invert Yaw"
              checked={cfg.invert_yaw}
              onChange={(checked) => void updateConfig({ invert_yaw: checked })}
            />
          </PanelSectionRow>

          {!(cfg.horizon_lock ?? true) && (
            <PanelSectionRow>
              <ToggleField
                label="Invert Pitch"
                checked={cfg.invert_pitch}
                onChange={(checked) => void updateConfig({ invert_pitch: checked })}
              />
            </PanelSectionRow>
          )}
        </PanelSection>
      )}

      <PanelSection title="Diagnostics">
        <PanelSectionRow>
          <div
            style={{
              fontSize: "12px",
              padding: "8px 10px",
              borderRadius: "6px",
              background: mpPatched
                ? "rgba(63, 185, 80, 0.14)"
                : mpInstalled
                ? "rgba(210, 153, 34, 0.16)"
                : "rgba(255, 255, 255, 0.06)",
              border: mpPatched
                ? "1px solid rgba(63, 185, 80, 0.4)"
                : mpInstalled
                ? "1px solid rgba(210, 153, 34, 0.45)"
                : "1px solid rgba(255, 255, 255, 0.12)",
              display: "flex",
              flexDirection: "column",
              gap: "4px",
            }}
          >
            <div style={{ fontWeight: 600 }}>
              {mpPatched
                ? "Patched MagicPodsCore Active"
                : mpOverwritten
                ? "MagicPods Update Overwrote Patch"
                : mpInstalled
                ? "Stock MagicPodsCore Detected"
                : "Standalone Mode"}
            </div>
            <div style={{ opacity: 0.85 }}>
              {mpPatched
                ? mpAutoSwitchPatched
                  ? "Shared L2CAP head tracking, seamless Apple/Linux auto-switch, ANC, battery, and ear detection are active together."
                  : "Shared L2CAP head tracking is active. Click Update below to also enable seamless Apple/Linux auto-switching."
                : mpOverwritten
                ? "A MagicPods update replaced magicpodscore with stock. Click Re-apply below to restore Head Tracking and seamless Auto-Switch."
                : mpInstalled
                ? "Static Spatial works now. Install patched MagicPodsCore below for shared Head Tracking and seamless Apple/Linux auto-switching."
                : "MagicPods is not installed. SpatialPods can connect directly to AirPods over L2CAP."}
            </div>
            {mpEnv?.stock_backup_present && (
              <div style={{ opacity: 0.7 }}>Stock backup preserved (.orig / .stock.bak).</div>
            )}
            {mpMsg && <div style={{ opacity: 0.9, marginTop: "2px" }}>{mpMsg}</div>}
          </div>
        </PanelSectionRow>
        {mpInstalled && (
          <PanelSectionRow>
            <ButtonItem
              layout="below"
              disabled={installingMp || enablingBluez || busy}
              onClick={() => void handleInstallMagicPodsCore()}
            >
              {installingMp
                ? "Installing Patched MagicPodsCore…"
                : mpOverwritten
                ? "Re-apply Patched MagicPodsCore"
                : mpPatched
                ? "Update Patched MagicPodsCore"
                : "Install Patched MagicPodsCore"}
            </ButtonItem>
          </PanelSectionRow>
        )}
        {!resp?.bluez?.apple_device_id_configured && resp?.runtime === "decky" && (
          <PanelSectionRow>
            <ButtonItem
              layout="below"
              disabled={enablingBluez || installingMp || busy}
              onClick={() => void handleEnableAppleDeviceId()}
            >
              {enablingBluez
                ? "Configuring BlueZ (004C)…"
                : "Enable Apple Multipoint (004C)"}
            </ButtonItem>
          </PanelSectionRow>
        )}
        <PanelSectionRow>
          <div style={{ fontSize: "12px", opacity: 0.8, display: "flex", flexDirection: "column", gap: "3px" }}>
            <div>
              BlueZ Apple DeviceID (004C):{" "}
              {resp?.bluez?.apple_device_id_configured
                ? "Configured"
                : "Not set (optional if IMU already streams)"}
            </div>
            <div>
              Steam Deck IMU:{" "}
              {st?.deck_imu_available
                ? st.deck_imu_active
                  ? "Active (fusing)"
                  : "Detected (idle)"
                : "Not present on this host"}
            </div>
            <div>
              Version: v{resp?.plugin_version ?? updateInfo?.current_version ?? "0.1.1"} (
              {resp?.runtime === "millennium" ? "Millennium" : "Decky"})
              {updateInfo?.latest_version && !updateInfo.update_available
                ? " · Up to date"
                : ""}
            </div>
            {updateMsg && !updateInfo?.update_available && (
              <div style={{ opacity: 0.9 }}>{updateMsg}</div>
            )}
          </div>
        </PanelSectionRow>
        <PanelSectionRow>
          <ButtonItem
            layout="below"
            disabled={checkingUpdate || updating}
            onClick={() => void handleCheckUpdate(true)}
          >
            {checkingUpdate ? "Checking for Updates…" : "Check for Updates"}
          </ButtonItem>
        </PanelSectionRow>
        <PanelSectionRow>
          <ButtonItem
            layout="below"
            onClick={() => void restartDaemonRpc().then((next) => setResp(next))}
          >
            Restart SpatialPods Daemon
          </ButtonItem>
        </PanelSectionRow>
      </PanelSection>
    </>
  );
}

export default definePlugin(() => {
  const onRecentered = (evt: RecenterEvent) => {
    if (evt?.source && evt.source !== "ui") {
      try {
        toaster.toast({
          title: "SpatialPods",
          body: "Head tracking recentered",
          duration: 1500,
        });
      } catch {
        // Ignore toast errors when overlay is unavailable.
      }
    }
  };
  const listener = addEventListener<[RecenterEvent]>("spatialpods_recentered", onRecentered);

  // Track active Steam App in the background so Per-Game Profiles switch hands-free
  // even when the SpatialPods QAM panel is closed.
  let lastAppId: string | null = getRunningAppId();
  void setActiveAppRpc(lastAppId).catch(() => {});
  const appPollTimer = window.setInterval(() => {
    const currentAppId = getRunningAppId();
    if (currentAppId !== lastAppId) {
      lastAppId = currentAppId;
      void setActiveAppRpc(currentAppId).catch(() => {});
    }
  }, 3000);

  return {
    name: "SpatialPods",
    titleView: <div className={staticClasses.Title}>SpatialPods</div>,
    content: <Content />,
    icon: <FaHeadphones />,
    onDismount() {
      window.clearInterval(appPollTimer);
      removeEventListener("spatialpods_recentered", listener);
    },
  };
});
