import path from "path";
import { fileURLToPath } from "url";
import deckyPlugin from "@decky/rollup";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const rootDir = path.resolve(__dirname, "..");

const deckyApiShim = path.resolve(__dirname, "shims/decky-api.ts");
const deckyUiShim = path.resolve(__dirname, "shims/decky-ui.tsx");

const base = deckyPlugin({}, rootDir);

// Keep @decky/rollup's typescript/commonjs/node-resolve/json/replace plugins,
// drop Decky's `delete` and `externalGlobals` (we bind React globals cleanly via IIFE).
const filteredPlugins = (base.plugins || []).filter((p) => {
  const name = p && typeof p === "object" ? p.name : "";
  return name !== "delete" && name !== "rollup-plugin-external-globals" && name !== "import-assets";
});

const aliasDeckyToMillennium = {
  name: "alias-decky-to-millennium",
  resolveId(source) {
    if (source === "@decky/api") return deckyApiShim;
    if (source === "@decky/ui") return deckyUiShim;
    return null;
  },
};

const banner = `const MILLENNIUM_IS_CLIENT_MODULE = true;
const pluginName = "spatial-pods";
(function () {
  if (!window.PLUGIN_LIST) window.PLUGIN_LIST = {};
  if (!window.PLUGIN_LIST[pluginName]) window.PLUGIN_LIST[pluginName] = {};
  if (!window.MILLENNIUM_PLUGIN_SETTINGS_STORE) window.MILLENNIUM_PLUGIN_SETTINGS_STORE = {};
  if (!window.MILLENNIUM_PLUGIN_SETTINGS_STORE[pluginName]) window.MILLENNIUM_PLUGIN_SETTINGS_STORE[pluginName] = {};
  if (!window.MILLENNIUM_SIDEBAR_NAVIGATION_PANELS) window.MILLENNIUM_SIDEBAR_NAVIGATION_PANELS = {};
  if (!window.DFL && window.MILLENNIUM_API) window.DFL = window.MILLENNIUM_API;
})();
const __spatialpodsMillenniumBundle = (function () {`;

const footer = `
  return __spatialpods_exports;
})();
(async function ExecutePluginModule() {
  try {
    const mod = __spatialpodsMillenniumBundle;
    Object.assign(window.PLUGIN_LIST[pluginName], {
      ...mod,
      __millennium_internal_plugin_name_do_not_use_or_change__: pluginName,
    });
    const factory = typeof mod.default === "function" ? mod.default : null;
    if (!factory) {
      console.error("[SpatialPods/Millennium] Missing default plugin export");
      return;
    }
    const mounted = await factory();
    if (mounted && mounted.icon !== undefined && mounted.content !== undefined) {
      if (mounted.title === undefined) mounted.title = "SpatialPods";
      window.MILLENNIUM_SIDEBAR_NAVIGATION_PANELS[pluginName] = mounted;
      window.MILLENNIUM_BACKEND_IPC?.postMessage?.(1, { pluginName });
      console.log("[SpatialPods/Millennium] Mounted in Millennium sidebar");
    } else {
      console.warn("[SpatialPods/Millennium] Plugin did not return sidebar props", mounted);
    }
  } catch (err) {
    console.error("[SpatialPods/Millennium] Failed to initialize plugin:", err);
  }
})();`;

export default {
  input: path.resolve(rootDir, "src/index.tsx"),
  plugins: [aliasDeckyToMillennium, ...filteredPlugins],
  context: "window",
  external: ["react", "react/jsx-runtime", "react-dom"],
  output: {
    file: path.resolve(__dirname, "dist/index.js"),
    format: "iife",
    name: "__spatialpods_exports",
    exports: "named",
    sourcemap: false,
    globals: {
      react: "window.SP_REACT",
      "react/jsx-runtime": "window.SP_JSX_FACTORY",
      "react-dom": "window.SP_REACTDOM",
    },
    banner,
    footer,
  },
};
