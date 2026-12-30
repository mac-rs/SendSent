import type { PlatformAppProps } from "../types";
import { DesktopApp } from "../DesktopApp";

export function WindowsApp(props: PlatformAppProps) {
  return <DesktopApp shell="windows" app={props}/>;
}
