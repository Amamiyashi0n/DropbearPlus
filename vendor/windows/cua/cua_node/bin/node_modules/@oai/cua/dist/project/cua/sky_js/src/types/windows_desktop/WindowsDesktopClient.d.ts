import type * as DragHandle from "../full-desktop/DragHandle";
import type * as GetScreenshot from "../full-desktop/GetScreenshot";
import type * as Click from "./Click";
import type * as Close from "./Close";
import type * as Drag from "./Drag";
import type * as Move from "./Move";
import type * as Paste from "./Paste";
import type * as PressKey from "./PressKey";
import type * as Scroll from "./Scroll";
import type * as TypeText from "./TypeText";
/** A host-enabled Windows desktop session. Coordinates are relative to the latest screenshot. */
export type WindowsDesktopClient = {
    target: "windows_desktop";
    get_screenshot: GetScreenshot.Function;
    click: Click.Function;
    drag: Drag.Function;
    drag_handle: DragHandle.Function;
    scroll: Scroll.Function;
    move: Move.Function;
    type_text: TypeText.Function;
    press_key: PressKey.Function;
    paste: Paste.Function;
    close: Close.Function;
};
