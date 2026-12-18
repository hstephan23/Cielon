import installer from "./install.rb";
import envelope from "./release.json" with { type: "json" };
import windowsInstaller from "./install.ps1";
import windowsEnvelope from "./release-windows-x86_64.json" with { type: "json" };
import mark from "./assets/cielon.svg";
import appIcon from "./assets/app.webp";
import sky from "./assets/sky.webp";
import bricolage from "./assets/fonts/bricolage-grotesque.woff2";
import newsreader from "./assets/fonts/newsreader.woff2";
import newsreaderItalic from "./assets/fonts/newsreader-italic.woff2";
import jetbrainsMono from "./assets/fonts/jetbrains-mono.woff2";
import { serve } from "./download.mjs";

const assets = {
  "/assets/cielon.svg": [mark, "image/svg+xml; charset=utf-8"],
  "/assets/app.webp": [appIcon, "image/webp"],
  "/assets/sky.webp": [sky, "image/webp"],
  "/assets/fonts/bricolage-grotesque.woff2": [bricolage, "font/woff2"],
  "/assets/fonts/newsreader.woff2": [newsreader, "font/woff2"],
  "/assets/fonts/newsreader-italic.woff2": [newsreaderItalic, "font/woff2"],
  "/assets/fonts/jetbrains-mono.woff2": [jetbrainsMono, "font/woff2"]
};

export default {
  fetch(request, env) {
    return serve(request, env, installer, envelope, assets, {
      installer: windowsInstaller,
      envelope: windowsEnvelope
    });
  }
};
