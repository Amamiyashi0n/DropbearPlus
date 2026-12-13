import type * as FullDesktop from "./full-desktop";
import type * as Window from "./window";
import type * as Window2 from "./window2";
import type * as Windows3 from "./windows_3";
import type * as WindowsDesktop from "./windows_desktop";
export type SkyClient = FullDesktop.Client | Window.Client | Window2.Client | Windows3.Client | WindowsDesktop.Client;
export type Options = FullDesktop.Options | Window.Options | Window2.Options | Windows3.Options | WindowsDesktop.Options;
