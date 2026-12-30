import type { PlatformAppProps } from "../types";
import { DesktopApp } from "../DesktopApp";

export function MacosApp(props: PlatformAppProps) {
  return <DesktopApp shell="macos" app={props}/>;
}
