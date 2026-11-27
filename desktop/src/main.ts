import { mount } from "svelte";
import "./styles/global.css";
import App from "./App.svelte";

// No browser context menu in the popup.
document.addEventListener("contextmenu", (event) => event.preventDefault());

// The popup is hidden most of the time: stop every animation while hidden so
// WebView2 does not keep compositing frames in the background. Hiding the
// window does not always fire `visibilitychange`, but the popup hides on
// focus loss, so blur/focus are the reliable signals.
const setPaused = (paused: boolean) => document.documentElement.classList.toggle("paused", paused);
document.addEventListener("visibilitychange", () => setPaused(document.hidden));
window.addEventListener("blur", () => setPaused(true));
window.addEventListener("focus", () => setPaused(false));
setPaused(!document.hasFocus());

export default mount(App, { target: document.getElementById("app")! });
