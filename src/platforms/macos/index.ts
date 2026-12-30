import type { PlatformModule } from "../types";
import { MacosApp } from "./MacosApp";

export const displayName = "macOS";
export const className = "macos";
export const App = MacosApp;

const mod: PlatformModule = { displayName, className, App };
export default mod;
