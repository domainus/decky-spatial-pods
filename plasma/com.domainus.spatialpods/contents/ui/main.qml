pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts

import org.kde.kirigami as Kirigami
import org.kde.plasma.components as PlasmaComponents3
import org.kde.plasma.core as PlasmaCore
import org.kde.plasma.plasma5support as Plasma5Support
import org.kde.plasma.plasmoid

PlasmoidItem {
    id: root

    property string daemonUrl: ""
    property string daemonToken: ""
    property var resp: null
    property var updateInfo: null
    property bool busy: false
    property bool checkingUpdate: false
    property bool updating: false
    property bool installingMp: false
    property string bannerError: ""
    property string statusNote: ""
    property bool sliderDragging: false
    property var pendingSliderPatch: null

    readonly property var st: resp && resp.status ? resp.status : null
    readonly property var cfg: st && st.config ? st.config : null
    readonly property var dev: st && st.active_device ? st.active_device : null
    readonly property var mpEnv: resp && resp.magicpods_env ? resp.magicpods_env : null
    readonly property bool mpInstalled: Boolean((mpEnv && mpEnv.plugin_installed) || (st && st.magicpods_connected))
    readonly property bool mpPatched: Boolean((dev && dev.magicpods_head_tracking_api) || (mpEnv && mpEnv.head_tracking_patched))
    readonly property bool mpAutoSwitchPatched: Boolean(mpEnv && mpEnv.auto_switch_patched)
    readonly property bool mpOverwritten: Boolean(mpEnv && mpEnv.patch_overwritten && !mpPatched)
    readonly property string mode: cfg ? (cfg.mode || "off") : "off"
    readonly property bool isActive: st ? Boolean(st.pipewire_active) : false
    readonly property bool isHeadTracked: mode === "head_tracked"

    switchWidth: Kirigami.Units.gridUnit * 12
    switchHeight: Kirigami.Units.gridUnit * 14

    Plasmoid.status: PlasmaCore.Types.ActiveStatus
    Plasmoid.icon: "audio-headphones"

    toolTipMainText: {
        if (!st) return "SpatialPods (Daemon offline)"
        if (mode === "head_tracked") return isActive ? "SpatialPods — Head-Tracked" : "SpatialPods — Head-Tracked (Bypassed)"
        if (mode === "static") return isActive ? "SpatialPods — Static 7.1" : "SpatialPods — Static (Bypassed)"
        return "SpatialPods — Off"
    }

    toolTipSubText: {
        if (!st) return bannerError || "Start spatialpods.service"
        var parts = []
        if (dev && dev.connected) parts.push(dev.name)
        if (isHeadTracked && st.pose && st.pose.packets_per_sec > 0) {
            parts.push("Yaw " + st.pose.yaw_deg.toFixed(1) + "° (" + Math.round(st.pose.packets_per_sec) + " Hz)")
        } else if (st.bypass_reason === "disconnected") {
            parts.push("Bypassed (AirPods disconnected)")
        } else if (st.bypass_reason === "not_worn") {
            parts.push("Bypassed (Earbuds removed)")
        }
        if (dev && dev.bluetooth_codec) {
            parts.push(shortCodec(dev.bluetooth_codec))
        }
        return parts.length > 0 ? parts.join(" · ") : "Middle-click to recenter"
    }

    function shortCodec(id) {
        if (!id) return ""
        var low = String(id).toLowerCase()
        if (low.indexOf("sbc_xq") >= 0) return "SBC-XQ (Low Latency)"
        if (low.indexOf("aac") >= 0) return "AAC (Standard)"
        if (low.indexOf("sbc") >= 0) return "SBC"
        return id
    }

    function findCodecOption(substr) {
        if (!dev || !dev.bluetooth_codec_options) return null
        for (var i = 0; i < dev.bluetooth_codec_options.length; i++) {
            var opt = dev.bluetooth_codec_options[i]
            if (String(opt.id).toLowerCase().indexOf(substr) >= 0) return opt
        }
        return null
    }

    function formatBypass(reason) {
        if (reason === "disconnected") return "Bypassed (AirPods disconnected)"
        if (reason === "yielded") return "Bypassed (Audio on another device)"
        if (reason === "not_worn") return "Bypassed (Earbuds removed)"
        if (reason === "voice_call") return "Bypassed (Voice call active)"
        return "Bypassed"
    }

    function refreshDaemonInfo() {
        var cmd = "cat \"$HOME/.local/share/spatial-pods/daemon.json\" 2>/dev/null || true"
        daemonInfoSource.disconnectSource(cmd)
        daemonInfoSource.connectSource(cmd)
    }

    function rpcCall(method, args, callback) {
        if (!daemonUrl || !daemonToken) {
            refreshDaemonInfo()
            if (callback) callback({ ok: false, error: "Connecting to SpatialPods daemon…" })
            return
        }
        var xhr = new XMLHttpRequest()
        xhr.open("POST", daemonUrl + "/rpc")
        xhr.setRequestHeader("Content-Type", "application/json")
        xhr.setRequestHeader("X-SpatialPods-Token", daemonToken)
        xhr.timeout = (method === "install_magicpods_core" || method === "apply_update") ? 95000 : 12000
        xhr.onreadystatechange = function() {
            if (xhr.readyState !== XMLHttpRequest.DONE) return
            if (xhr.status === 401 || xhr.status === 0) {
                daemonUrl = ""
                daemonToken = ""
                refreshDaemonInfo()
                if (callback) callback({ ok: false, error: "Reconnecting to SpatialPods daemon…" })
                return
            }
            try {
                var parsed = JSON.parse(xhr.responseText)
                bannerError = ""
                if (callback) callback(parsed)
            } catch (e) {
                if (callback) callback({ ok: false, error: "Invalid daemon response" })
            }
        }
        xhr.send(JSON.stringify({ method: method, args: args || [] }))
    }

    function fetchStatus() {
        if (sliderDragging || pendingSliderPatch !== null) return
        rpcCall("get_status", [], function(data) {
            if (data && data.ok) {
                if (!sliderDragging && pendingSliderPatch === null) {
                    resp = data
                }
                bannerError = ""
            } else if (data && data.error) {
                bannerError = data.error
            }
        })
    }

    function setConfig(patch) {
        busy = true
        rpcCall("set_config", [patch], function(data) {
            busy = false
            if (data && data.ok) {
                resp = data
                bannerError = ""
            } else if (data && data.error) {
                bannerError = data.error
            }
        })
    }

    function queueSliderPatch(patch) {
        if (!pendingSliderPatch) pendingSliderPatch = {}
        for (var k in patch) {
            pendingSliderPatch[k] = patch[k]
        }
        sliderDebounce.restart()
    }

    function installMagicPodsCore() {
        installingMp = true
        statusNote = "Downloading patched MagicPodsCore…"
        rpcCall("install_magicpods_core", [], function(data) {
            installingMp = false
            if (data && data.ok) {
                statusNote = data.message || "Patched MagicPodsCore installed"
                bannerError = ""
                fetchStatus()
            } else {
                statusNote = ""
                bannerError = (data && data.error) ? data.error : "Failed to install MagicPodsCore"
            }
        })
    }

    function checkUpdates(force) {
        checkingUpdate = true
        statusNote = ""
        rpcCall("check_update", [Boolean(force)], function(data) {
            checkingUpdate = false
            updateInfo = data
            if (data && !data.ok) {
                statusNote = data.error || "Update check failed"
            } else if (data && !data.update_available && force) {
                statusNote = "Up to date (v" + data.current_version + ")"
            }
        })
    }

    function applyUpdate() {
        updating = true
        statusNote = "Downloading and verifying update…"
        rpcCall("apply_update", [], function(data) {
            updating = false
            if (data && data.ok) {
                statusNote = data.restart_hint || ("Updated to v" + data.updated_to)
                if (updateInfo) {
                    updateInfo.update_available = false
                    updateInfo.current_version = data.updated_to
                }
            } else {
                statusNote = (data && data.error) ? data.error : "Update failed"
            }
        })
    }

    Plasma5Support.DataSource {
        id: daemonInfoSource
        engine: "executable"
        onNewData: function(sourceName, data) {
            var out = (data["stdout"] || "").trim()
            daemonInfoSource.disconnectSource(sourceName)
            if (!out) {
                bannerError = "SpatialPods service offline (spatialpods.service)"
                return
            }
            try {
                var parsed = JSON.parse(out)
                if (parsed.url && parsed.token) {
                    daemonUrl = parsed.url
                    daemonToken = parsed.token
                    bannerError = ""
                    root.fetchStatus()
                    if (!root.updateInfo) {
                        root.checkUpdates(false)
                    }
                }
            } catch (e) {
                bannerError = "Could not parse daemon.json"
            }
        }
    }

    Timer {
        id: pollTimer
        interval: root.expanded ? 900 : 3000
        running: true
        repeat: true
        onTriggered: {
            if (!root.daemonUrl) {
                root.refreshDaemonInfo()
            } else {
                root.fetchStatus()
            }
        }
    }

    Timer {
        id: sliderDebounce
        interval: 110
        repeat: false
        onTriggered: {
            if (root.pendingSliderPatch !== null) {
                var patch = root.pendingSliderPatch
                root.pendingSliderPatch = null
                root.setConfig(patch)
            }
        }
    }

    Component.onCompleted: {
        refreshDaemonInfo()
    }

    compactRepresentation: MouseArea {
        id: compactRoot
        acceptedButtons: Qt.LeftButton | Qt.MiddleButton
        hoverEnabled: true

        onClicked: function(mouse) {
            if (mouse.button === Qt.MiddleButton) {
                if (root.isHeadTracked) {
                    root.rpcCall("recenter", [], function(d) {
                        if (d && d.ok) root.resp = d
                    })
                } else {
                    root.setConfig({ mode: root.mode === "off" ? "head_tracked" : "off" })
                }
            } else {
                root.expanded = !root.expanded
                if (root.expanded) root.fetchStatus()
            }
        }

        Kirigami.Icon {
            anchors.centerIn: parent
            width: Math.min(parent.width, parent.height)
            height: width
            source: Qt.resolvedUrl("../icons/spatialpods.svg")
            isMask: true
            color: root.isActive ? Kirigami.Theme.highlightColor : Kirigami.Theme.textColor
            opacity: root.st ? 1.0 : 0.45
        }
    }

    fullRepresentation: Item {
        Layout.preferredWidth: Kirigami.Units.gridUnit * 22
        Layout.preferredHeight: Kirigami.Units.gridUnit * 30
        Layout.minimumWidth: Kirigami.Units.gridUnit * 19
        Layout.minimumHeight: Kirigami.Units.gridUnit * 22

        PlasmaComponents3.ScrollView {
            anchors.fill: parent
            contentWidth: availableWidth

            ColumnLayout {
                width: parent.width - Kirigami.Units.smallSpacing * 2
                x: Kirigami.Units.smallSpacing
                spacing: Kirigami.Units.smallSpacing

                // Header
                RowLayout {
                    Layout.fillWidth: true
                    spacing: Kirigami.Units.smallSpacing

                    Kirigami.Icon {
                        source: Qt.resolvedUrl("../icons/spatialpods.svg")
                        isMask: true
                        color: root.isActive ? Kirigami.Theme.highlightColor : Kirigami.Theme.textColor
                        Layout.preferredWidth: Kirigami.Units.iconSizes.medium
                        Layout.preferredHeight: Kirigami.Units.iconSizes.medium
                    }

                    ColumnLayout {
                        Layout.fillWidth: true
                        spacing: 1

                        PlasmaComponents3.Label {
                            text: (root.dev && root.dev.connected) ? root.dev.name : "SpatialPods"
                            font.bold: true
                            elide: Text.ElideRight
                            Layout.fillWidth: true
                        }
                        PlasmaComponents3.Label {
                            text: {
                                if (!root.st) return root.bannerError || "Connecting…"
                                var sinkTxt = root.isActive
                                    ? ("Active · Node #" + root.st.pipewire_node_id)
                                    : root.formatBypass(root.st.bypass_reason)
                                if (root.dev && root.dev.ear_status === "worn") return sinkTxt + " · In ear"
                                if (root.dev && root.dev.ear_status === "partially_worn") return sinkTxt + " · One ear"
                                if (root.dev && root.dev.ear_status === "not_worn") return sinkTxt + " · Removed"
                                return sinkTxt
                            }
                            opacity: 0.75
                            font.pointSize: Kirigami.Theme.smallFont.pointSize
                            elide: Text.ElideRight
                            Layout.fillWidth: true
                        }
                    }
                }

                // Update banner
                Rectangle {
                    visible: Boolean(root.updateInfo && root.updateInfo.update_available)
                    Layout.fillWidth: true
                    radius: Kirigami.Units.smallSpacing
                    color: Qt.rgba(Kirigami.Theme.highlightColor.r, Kirigami.Theme.highlightColor.g, Kirigami.Theme.highlightColor.b, 0.16)
                    border.color: Kirigami.Theme.highlightColor
                    border.width: 1
                    implicitHeight: updCol.implicitHeight + Kirigami.Units.smallSpacing * 2

                    ColumnLayout {
                        id: updCol
                        anchors.fill: parent
                        anchors.margins: Kirigami.Units.smallSpacing
                        spacing: 4

                        PlasmaComponents3.Label {
                            text: root.updateInfo ? ("Update available: v" + root.updateInfo.latest_version) : ""
                            font.bold: true
                            font.pointSize: Kirigami.Theme.smallFont.pointSize
                        }
                        PlasmaComponents3.Button {
                            visible: Boolean(root.updateInfo && root.updateInfo.can_auto_update)
                            Layout.fillWidth: true
                            enabled: !root.updating
                            text: root.updating ? "Updating…" : "Update Now"
                            onClicked: root.applyUpdate()
                        }
                    }
                }

                // MagicPodsCore overwrite / stock guard banner
                Rectangle {
                    visible: root.mpInstalled && !root.mpPatched
                    Layout.fillWidth: true
                    radius: Kirigami.Units.smallSpacing
                    color: Qt.rgba(Kirigami.Theme.neutralTextColor.r, Kirigami.Theme.neutralTextColor.g, Kirigami.Theme.neutralTextColor.b, 0.16)
                    border.color: Kirigami.Theme.neutralTextColor
                    border.width: 1
                    implicitHeight: mpGuardCol.implicitHeight + Kirigami.Units.smallSpacing * 2

                    ColumnLayout {
                        id: mpGuardCol
                        anchors.fill: parent
                        anchors.margins: Kirigami.Units.smallSpacing
                        spacing: 4

                        PlasmaComponents3.Label {
                            text: root.mpOverwritten
                                ? "MagicPods update overwrote patch"
                                : "Stock MagicPodsCore detected"
                            font.bold: true
                            font.pointSize: Kirigami.Theme.smallFont.pointSize
                            Layout.fillWidth: true
                            wrapMode: Text.WordWrap
                        }
                        PlasmaComponents3.Label {
                            text: root.mpOverwritten
                                ? "Re-apply patched MagicPodsCore to restore Head Tracking + Seamless Auto-Switch."
                                : "Install patched MagicPodsCore for shared Head Tracking + Seamless Auto-Switch."
                            opacity: 0.85
                            font.pointSize: Kirigami.Theme.smallFont.pointSize
                            Layout.fillWidth: true
                            wrapMode: Text.WordWrap
                        }
                        PlasmaComponents3.Button {
                            Layout.fillWidth: true
                            enabled: !root.installingMp && !root.busy
                            text: root.installingMp
                                ? "Installing MagicPodsCore…"
                                : (root.mpOverwritten ? "Re-apply Patched MagicPodsCore" : "Install Patched MagicPodsCore")
                            onClicked: root.installMagicPodsCore()
                        }
                    }
                }

                // Error banner
                PlasmaComponents3.Label {
                    visible: Boolean(root.bannerError || (root.st && root.st.last_error))
                    Layout.fillWidth: true
                    wrapMode: Text.WordWrap
                    color: Kirigami.Theme.negativeTextColor
                    font.pointSize: Kirigami.Theme.smallFont.pointSize
                    text: (root.st && root.st.last_error) ? root.st.last_error : root.bannerError
                }

                // Mode selector (Off / Static / Head-Tracked)
                RowLayout {
                    Layout.fillWidth: true
                    spacing: 4

                    PlasmaComponents3.Button {
                        Layout.fillWidth: true
                        checkable: true
                        checked: root.mode === "off"
                        enabled: !root.busy && root.cfg !== null
                        text: "Off"
                        onClicked: root.setConfig({ mode: "off" })
                    }
                    PlasmaComponents3.Button {
                        Layout.fillWidth: true
                        checkable: true
                        checked: root.mode === "static"
                        enabled: !root.busy && root.cfg !== null
                        text: "Static 7.1"
                        onClicked: root.setConfig({ mode: "static" })
                    }
                    PlasmaComponents3.Button {
                        Layout.fillWidth: true
                        checkable: true
                        checked: root.mode === "head_tracked"
                        enabled: !root.busy && root.cfg !== null
                        text: "Head-Tracked"
                        onClicked: root.setConfig({ mode: "head_tracked" })
                    }
                }

                // Codec row + one-tap SBC-XQ / AAC toggle
                RowLayout {
                    visible: Boolean(root.dev && root.dev.connected && root.dev.bluetooth_codec)
                    Layout.fillWidth: true
                    spacing: Kirigami.Units.smallSpacing

                    PlasmaComponents3.Label {
                        Layout.fillWidth: true
                        font.pointSize: Kirigami.Theme.smallFont.pointSize
                        opacity: 0.85
                        text: "Codec: " + root.shortCodec(root.dev ? root.dev.bluetooth_codec : "")
                        elide: Text.ElideRight
                    }
                    PlasmaComponents3.Button {
                        readonly property var sbcOpt: root.findCodecOption("sbc_xq")
                        readonly property var aacOpt: root.findCodecOption("aac")
                        readonly property bool isSbcXq: Boolean(root.dev && root.dev.bluetooth_codec && String(root.dev.bluetooth_codec).toLowerCase().indexOf("sbc_xq") >= 0)
                        visible: sbcOpt !== null && aacOpt !== null
                        enabled: !root.busy
                        text: isSbcXq ? "Use AAC" : "Use SBC-XQ"
                        onClicked: {
                            var target = isSbcXq ? aacOpt.id : sbcOpt.id
                            root.busy = true
                            root.rpcCall("set_codec", [target], function(d) {
                                root.busy = false
                                if (d && d.ok) root.resp = d
                            })
                        }
                    }
                }

                Kirigami.Separator { Layout.fillWidth: true }

                // Head Tracking section
                ColumnLayout {
                    visible: root.isHeadTracked && root.cfg !== null
                    Layout.fillWidth: true
                    spacing: Kirigami.Units.smallSpacing

                    RowLayout {
                        Layout.fillWidth: true
                        PlasmaComponents3.Button {
                            Layout.fillWidth: true
                            icon.name: "view-refresh"
                            enabled: !root.busy
                            text: "Recenter Now"
                            onClicked: {
                                root.rpcCall("recenter", [], function(d) {
                                    if (d && d.ok) root.resp = d
                                })
                            }
                        }
                    }

                    // Visual Head-Tracking Compass Bar (-90° L to +90° R)
                    RowLayout {
                        Layout.fillWidth: true
                        spacing: 6

                        PlasmaComponents3.Label {
                            text: "L"
                            opacity: 0.6
                            font.pointSize: Kirigami.Theme.smallFont.pointSize
                        }
                        Rectangle {
                            id: compassTrack
                            Layout.fillWidth: true
                            height: 14
                            radius: 7
                            color: Qt.rgba(Kirigami.Theme.textColor.r, Kirigami.Theme.textColor.g, Kirigami.Theme.textColor.b, 0.10)
                            border.color: Qt.rgba(Kirigami.Theme.textColor.r, Kirigami.Theme.textColor.g, Kirigami.Theme.textColor.b, 0.20)
                            border.width: 1

                            // Center tick
                            Rectangle {
                                anchors.horizontalCenter: parent.horizontalCenter
                                anchors.verticalCenter: parent.verticalCenter
                                width: 2
                                height: parent.height - 4
                                radius: 1
                                color: Qt.rgba(Kirigami.Theme.textColor.r, Kirigami.Theme.textColor.g, Kirigami.Theme.textColor.b, 0.35)
                            }

                            // Live yaw indicator (+yaw = head turned left -> marker moves left)
                            Rectangle {
                                readonly property real yawClamped: (root.st && root.st.pose)
                                    ? Math.max(-90, Math.min(90, root.st.pose.yaw_deg))
                                    : 0
                                readonly property real norm: 0.5 - (yawClamped / 90.0) * 0.45
                                readonly property bool isRecentering: Boolean(root.st && root.st.pose && root.st.pose.recentering)
                                width: 10
                                height: 10
                                radius: 5
                                anchors.verticalCenter: parent.verticalCenter
                                x: Math.max(2, Math.min(parent.width - width - 2, parent.width * norm - width / 2))
                                color: isRecentering ? Kirigami.Theme.neutralTextColor : Kirigami.Theme.highlightColor

                                Behavior on x {
                                    NumberAnimation { duration: 75 }
                                }
                            }
                        }
                        PlasmaComponents3.Label {
                            text: "R"
                            opacity: 0.6
                            font.pointSize: Kirigami.Theme.smallFont.pointSize
                        }
                    }

                    PlasmaComponents3.Label {
                        Layout.fillWidth: true
                        font.pointSize: Kirigami.Theme.smallFont.pointSize
                        opacity: 0.8
                        text: {
                            if (!root.st || !root.st.pose) return "IMU: waiting…"
                            var p = root.st.pose
                            var line = "Yaw " + p.yaw_deg.toFixed(1) + "°"
                            if (root.cfg && !root.cfg.horizon_lock) {
                                line += " · Pitch " + p.pitch_deg.toFixed(1) + "°"
                            }
                            if (p.recentering) line += " (recentering…)"
                            line += " · " + Math.round(p.packets_per_sec) + " Hz"
                            return line
                        }
                    }

                    RowLayout {
                        Layout.fillWidth: true
                        PlasmaComponents3.Label {
                            Layout.fillWidth: true
                            text: "Smart Auto-Recenter"
                        }
                        PlasmaComponents3.Switch {
                            checked: Boolean(root.cfg && root.cfg.smart_auto_recenter)
                            onToggled: root.setConfig({ smart_auto_recenter: checked })
                        }
                    }

                    RowLayout {
                        Layout.fillWidth: true
                        PlasmaComponents3.Label {
                            Layout.fillWidth: true
                            text: "Horizon Lock (Yaw Only)"
                        }
                        PlasmaComponents3.Switch {
                            checked: Boolean(root.cfg && root.cfg.horizon_lock)
                            onToggled: root.setConfig({ horizon_lock: checked })
                        }
                    }

                    // Tracking Intensity slider
                    RowLayout {
                        Layout.fillWidth: true
                        PlasmaComponents3.Label {
                            Layout.fillWidth: true
                            text: "Tracking Intensity"
                            font.pointSize: Kirigami.Theme.smallFont.pointSize
                        }
                        PlasmaComponents3.Label {
                            text: root.cfg ? Number(root.cfg.tracking_gain).toFixed(1) + "×" : "1.0×"
                            font.pointSize: Kirigami.Theme.smallFont.pointSize
                        }
                    }
                    PlasmaComponents3.Slider {
                        Layout.fillWidth: true
                        from: 0.5
                        to: 1.5
                        stepSize: 0.1
                        value: root.cfg ? root.cfg.tracking_gain : 1.0
                        onPressedChanged: root.sliderDragging = pressed
                        onMoved: root.queueSliderPatch({ tracking_gain: Number(value.toFixed(2)) })
                    }

                    Kirigami.Separator { Layout.fillWidth: true }
                }

                // HRTF & Acoustic Tuning (visible in Static or Head-Tracked)
                ColumnLayout {
                    visible: root.mode !== "off" && root.cfg !== null
                    Layout.fillWidth: true
                    spacing: 4

                    // One-tap Acoustic Quick Presets
                    RowLayout {
                        Layout.fillWidth: true
                        spacing: 4

                        PlasmaComponents3.Button {
                            Layout.fillWidth: true
                            enabled: !root.busy
                            text: "Gaming"
                            onClicked: root.rpcCall("apply_preset", ["gaming"], function(d) {
                                if (d && d.ok) root.resp = d
                            })
                        }
                        PlasmaComponents3.Button {
                            Layout.fillWidth: true
                            enabled: !root.busy
                            text: "Cinema"
                            onClicked: root.rpcCall("apply_preset", ["cinema"], function(d) {
                                if (d && d.ok) root.resp = d
                            })
                        }
                        PlasmaComponents3.Button {
                            Layout.fillWidth: true
                            enabled: !root.busy
                            text: "Music"
                            onClicked: root.rpcCall("apply_preset", ["music"], function(d) {
                                if (d && d.ok) root.resp = d
                            })
                        }
                    }

                    PlasmaComponents3.Label {
                        text: "HRTF Profile"
                        font.pointSize: Kirigami.Theme.smallFont.pointSize
                        opacity: 0.8
                    }
                    PlasmaComponents3.ComboBox {
                        id: profileCombo
                        Layout.fillWidth: true
                        Layout.minimumWidth: 0
                        model: (root.st && root.st.profiles) ? root.st.profiles : []
                        textRole: "name"
                        currentIndex: {
                            if (!root.st || !root.st.profiles || !root.cfg) return -1
                            for (var i = 0; i < root.st.profiles.length; i++) {
                                if (root.st.profiles[i].id === root.cfg.hrtf_profile) return i
                            }
                            return 0
                        }
                        onActivated: function(idx) {
                            if (root.st && root.st.profiles && root.st.profiles[idx]) {
                                root.setConfig({ hrtf_profile: root.st.profiles[idx].id })
                            }
                        }
                    }

                    // Room Ambience
                    RowLayout {
                        Layout.fillWidth: true
                        PlasmaComponents3.Label { Layout.fillWidth: true; text: "Room Ambience"; font.pointSize: Kirigami.Theme.smallFont.pointSize }
                        PlasmaComponents3.Label { text: Math.round((root.cfg ? root.cfg.room_ambience : 0.1) * 100) + "%"; font.pointSize: Kirigami.Theme.smallFont.pointSize }
                    }
                    PlasmaComponents3.Slider {
                        Layout.fillWidth: true
                        from: 0; to: 100; stepSize: 5
                        value: Math.round((root.cfg ? root.cfg.room_ambience : 0.1) * 100)
                        onPressedChanged: root.sliderDragging = pressed
                        onMoved: root.queueSliderPatch({ room_ambience: value / 100.0 })
                    }

                    // Stage Width
                    RowLayout {
                        Layout.fillWidth: true
                        PlasmaComponents3.Label { Layout.fillWidth: true; text: "Stage Width"; font.pointSize: Kirigami.Theme.smallFont.pointSize }
                        PlasmaComponents3.Label { text: Math.round(root.cfg ? root.cfg.stage_width_deg : 40) + "°"; font.pointSize: Kirigami.Theme.smallFont.pointSize }
                    }
                    PlasmaComponents3.Slider {
                        Layout.fillWidth: true
                        from: 25; to: 55; stepSize: 1
                        value: Math.round(root.cfg ? root.cfg.stage_width_deg : 40)
                        onPressedChanged: root.sliderDragging = pressed
                        onMoved: root.queueSliderPatch({ stage_width_deg: value })
                    }

                    // L/R Balance
                    RowLayout {
                        Layout.fillWidth: true
                        PlasmaComponents3.Label { Layout.fillWidth: true; text: "L/R Balance"; font.pointSize: Kirigami.Theme.smallFont.pointSize }
                        PlasmaComponents3.Label {
                            readonly property real b: root.cfg ? root.cfg.lr_balance_db : 0.0
                            text: (b > 0 ? "+" : "") + b.toFixed(1) + " dB"
                            font.pointSize: Kirigami.Theme.smallFont.pointSize
                        }
                    }
                    PlasmaComponents3.Slider {
                        Layout.fillWidth: true
                        from: -3.0; to: 3.0; stepSize: 0.2
                        value: root.cfg ? root.cfg.lr_balance_db : 0.0
                        onPressedChanged: root.sliderDragging = pressed
                        onMoved: root.queueSliderPatch({ lr_balance_db: Number(value.toFixed(1)) })
                    }

                    // Bass Warmth
                    RowLayout {
                        Layout.fillWidth: true
                        PlasmaComponents3.Label { Layout.fillWidth: true; text: "Bass Warmth"; font.pointSize: Kirigami.Theme.smallFont.pointSize }
                        PlasmaComponents3.Label {
                            readonly property real w: root.cfg ? root.cfg.bass_boost_db : 0.0
                            text: (w > 0 ? "+" : "") + w.toFixed(1) + " dB"
                            font.pointSize: Kirigami.Theme.smallFont.pointSize
                        }
                    }
                    PlasmaComponents3.Slider {
                        Layout.fillWidth: true
                        from: -3.0; to: 6.0; stepSize: 0.5
                        value: root.cfg ? root.cfg.bass_boost_db : 0.0
                        onPressedChanged: root.sliderDragging = pressed
                        onMoved: root.queueSliderPatch({ bass_boost_db: Number(value.toFixed(1)) })
                    }

                    // Quick Action Row: 7.1 Test Sweep | Import .sofa | Reset
                    RowLayout {
                        Layout.fillWidth: true
                        spacing: 4

                        PlasmaComponents3.Button {
                            Layout.fillWidth: true
                            enabled: root.isActive && !root.busy
                            text: "Test 7.1"
                            onClicked: root.rpcCall("test_sweep", [], function(d) {
                                if (d && d.ok) root.statusNote = "Playing 7.1 speaker sweep…"
                            })
                        }
                        PlasmaComponents3.Button {
                            Layout.fillWidth: true
                            enabled: !root.busy
                            text: "Import .sofa"
                            onClicked: {
                                var home = (root.resp && root.resp.home_dir) ? root.resp.home_dir : ""
                                root.rpcCall("__pick_sofa_file__", [home], function(pick) {
                                    if (pick && pick.ok && pick.path) {
                                        root.rpcCall("import_sofa", [pick.path], function(res) {
                                            if (res && res.ok) {
                                                root.resp = res
                                                root.statusNote = "Imported custom .sofa profile"
                                            } else if (res && res.error) {
                                                root.bannerError = res.error
                                            }
                                        })
                                    }
                                })
                            }
                        }
                        PlasmaComponents3.Button {
                            enabled: !root.busy
                            text: "Reset"
                            onClicked: root.rpcCall("reset_tuning", [], function(d) {
                                if (d && d.ok) root.resp = d
                            })
                        }
                    }

                    Kirigami.Separator { Layout.fillWidth: true }
                }

                // Automation switches
                RowLayout {
                    visible: root.cfg !== null
                    Layout.fillWidth: true
                    PlasmaComponents3.Label { Layout.fillWidth: true; text: "Auto-Bypass When Disconnected" }
                    PlasmaComponents3.Switch {
                        checked: Boolean(root.cfg && root.cfg.auto_activate_on_airpods)
                        onToggled: root.setConfig({ auto_activate_on_airpods: checked })
                    }
                }

                RowLayout {
                    visible: root.cfg !== null
                    Layout.fillWidth: true
                    PlasmaComponents3.Label { Layout.fillWidth: true; text: "Pause When Earbuds Removed" }
                    PlasmaComponents3.Switch {
                        checked: Boolean(root.cfg && root.cfg.pause_on_ear_remove)
                        onToggled: root.setConfig({ pause_on_ear_remove: checked })
                    }
                }

                RowLayout {
                    visible: root.resp !== null
                    Layout.fillWidth: true
                    PlasmaComponents3.Label { Layout.fillWidth: true; text: "Per-Headset Tuning" }
                    PlasmaComponents3.Switch {
                        checked: root.resp ? Boolean(root.resp.use_per_device) : true
                        onToggled: root.rpcCall("set_use_per_device", [checked], function(d) {
                            if (d && d.ok) root.resp = d
                        })
                    }
                }

                RowLayout {
                    visible: root.mpInstalled && root.mpPatched
                    Layout.fillWidth: true
                    spacing: 4

                    PlasmaComponents3.Label {
                        Layout.fillWidth: true
                        font.pointSize: Kirigami.Theme.smallFont.pointSize
                        opacity: 0.78
                        elide: Text.ElideRight
                        text: root.mpAutoSwitchPatched
                            ? "MagicPodsCore: Patched (HT + Auto-Switch)"
                            : "MagicPodsCore: Patched (Head Tracking)"
                    }
                    PlasmaComponents3.Button {
                        enabled: !root.installingMp && !root.busy
                        text: root.installingMp ? "Updating…" : "Update Core"
                        onClicked: root.installMagicPodsCore()
                    }
                }

                Kirigami.Separator { Layout.fillWidth: true }

                // Footer: version + update check + daemon restart
                PlasmaComponents3.Label {
                    visible: root.statusNote.length > 0
                    Layout.fillWidth: true
                    wrapMode: Text.WordWrap
                    font.pointSize: Kirigami.Theme.smallFont.pointSize
                    opacity: 0.85
                    text: root.statusNote
                }

                RowLayout {
                    Layout.fillWidth: true
                    spacing: 4

                    PlasmaComponents3.Label {
                        Layout.fillWidth: true
                        font.pointSize: Kirigami.Theme.smallFont.pointSize
                        opacity: 0.65
                        text: "v" + ((root.resp && root.resp.plugin_version) ? root.resp.plugin_version : "0.1.8")
                    }
                    PlasmaComponents3.Button {
                        enabled: !root.checkingUpdate && !root.updating
                        text: root.checkingUpdate ? "Checking…" : "Updates"
                        onClicked: root.checkUpdates(true)
                    }
                    PlasmaComponents3.Button {
                        enabled: !root.busy
                        text: "Restart"
                        onClicked: root.rpcCall("restart_daemon", [], function(d) {
                            if (d && d.ok) {
                                root.resp = d
                                root.statusNote = "Daemon restarted"
                            }
                        })
                    }
                }
            }
        }
    }
}
