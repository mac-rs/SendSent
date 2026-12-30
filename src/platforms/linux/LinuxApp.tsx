import type { PlatformAppProps } from "../types";
import { DesktopApp } from "../DesktopApp";

export function LinuxApp(props: PlatformAppProps) {
  return <DesktopApp shell="linux" app={props}/>;
}
