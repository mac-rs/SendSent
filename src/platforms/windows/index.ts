import type { PlatformModule } from "../types";
import { WindowsApp } from "./WindowsApp";

export const displayName = "Windows";
export const className = "windows";
export const App = WindowsApp;

const mod: PlatformModule = { displayName, className, App };
export default mod;
