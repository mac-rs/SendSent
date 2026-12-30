import type { PlatformModule } from "../types";
import { LinuxApp } from "./LinuxApp";

export const displayName = "Linux";
export const className = "linux";
export const App = LinuxApp;

const mod: PlatformModule = { displayName, className, App };
export default mod;
