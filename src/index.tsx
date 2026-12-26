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
import { callable, definePlugin } from "@decky/api";
import { FaHeadphones } from "react-icons/fa";

type SpatialMode = "off" | "static" | "head_tracked";
type TrackingAnchor = "fixed_screen" | "auto_recenter";
type ImuSourceMode = "auto" | "magic_pods" | "direct_l2cap" | "open_track";

interface DaemonConfig {
  mode: SpatialMode;
  hrtf_profile: string;
  anchor: TrackingAnchor;
  smart_auto_recenter: boolean;
  auto_recenter_delay_secs: number;
  auto_recenter_secs: number;
  tracking_gain: number;
  speaker_radius: number;
  room_ambience: number;
  horizon_lock: boolean;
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

interface ActiveDevice {
  name: string;
  address: string;
  vendor: number;
  model: number;
  connected: boolean;
  in_ear: boolean | null;
  supports_head_tracking: boolean;
  magicpods_head_tracking_api: boolean;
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
  target_sink: string | null;
  magicpods_connected: boolean;
  active_imu_source: string;
  active_device: ActiveDevice | null;
  pose: PoseTelemetry;
  profiles: HrtfProfile[];
  last_error: string | null;
}

interface StatusResponse {
  ok: boolean;
  status?: DaemonStatus;
  error?: string;
  use_per_game?: boolean;
  active_app_id?: string | null;
  bluez?: {
    apple_device_id_configured: boolean;
    config_path: string;
  };
}

const getStatusRpc = callable<[], StatusResponse>("get_status");
const setConfigRpc = callable<[Partial<DaemonConfig>], StatusResponse>("set_config");
const recenterRpc = callable<[], StatusResponse>("recenter");
const setActiveAppRpc = callable<[string | null], StatusResponse>("set_active_app");
const setUsePerGameRpc = callable<[boolean], StatusResponse>("set_use_per_game");
const restartDaemonRpc = callable<[], StatusResponse>("restart_daemon");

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

function getRunningAppId(): string | null {
  try {
    const app = Router.MainRunningApp;
    return app?.appid ? String(app.appid) : null;
  } catch {
    return null;
  }
}

function Content() {
  const [resp, setResp] = useState<StatusResponse | null>(null);
  const [busy, setBusy] = useState(false);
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

  const st = resp?.status;
  const cfg = st?.config;
  const dev = st?.active_device;
  const mode: SpatialMode = cfg?.mode ?? "off";

  const profileOptions = (st?.profiles ?? []).map((p) => ({
    data: p.id,
    label: p.builtin ? p.name : `${p.name} (Custom)`,
  }));

  return (
    <>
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
            </div>
            <div style={{ opacity: 0.8 }}>
              Spatial Sink:{" "}
              {st?.pipewire_active
                ? `Active (node #${st.pipewire_node_id})`
                : "Bypassed"}
            </div>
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
        )}

        {cfg && (
          <PanelSectionRow>
            <ToggleField
              label="Auto-Enable on AirPods Connect"
              description="Switch to Static Spatial when MagicPods detects connected headphones"
              checked={cfg.auto_activate_on_airpods}
              onChange={(checked) =>
                void updateConfig({ auto_activate_on_airpods: checked })
              }
            />
          </PanelSectionRow>
        )}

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
            <div style={{ fontSize: "12px", opacity: 0.85, display: "flex", flexDirection: "column", gap: "2px" }}>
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
              </div>
            </div>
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
          <div style={{ fontSize: "12px", opacity: 0.8, display: "flex", flexDirection: "column", gap: "3px" }}>
            <div>
              BlueZ Apple DeviceID (004C):{" "}
              {resp?.bluez?.apple_device_id_configured
                ? "Configured"
                : "Not set (optional if IMU already streams)"}
            </div>
            <div>
              MagicPods Head-Tracking API:{" "}
              {dev?.magicpods_head_tracking_api
                ? "Available (patched MagicPodsCore)"
                : "Stock MagicPodsCore (Static ready; patch Core for shared IMU)"}
            </div>
          </div>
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
  return {
    name: "SpatialPods",
    titleView: <div className={staticClasses.Title}>SpatialPods</div>,
    content: <Content />,
    icon: <FaHeadphones />,
    onDismount() {},
  };
});
