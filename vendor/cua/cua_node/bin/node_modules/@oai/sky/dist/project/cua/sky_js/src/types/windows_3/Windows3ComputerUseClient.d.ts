import type * as Mac from "../window";
import type * as Window2 from "../window2";
import type * as Click from "./Click";
import type * as GetWindow from "./GetWindow";
import type * as GetWindowState from "./GetWindowState";
import type * as ListApps from "./ListApps";
import type * as ListWindows from "./ListWindows";
import type * as Move from "./Move";
import type * as Scroll from "./Scroll";
import type { Window } from "./Window";
/** Existing app- and window-scoped actions keep their arguments and return type when bound to a Windows3 window. */
type WindowAction<Action extends (input: never) => unknown> = (input: Omit<Parameters<Action>[0], "app" | "window"> & {
    window: Window;
}) => ReturnType<Action>;
export interface Windows3ComputerUseClient {
    readonly target: "windows_3";
    list_apps: ListApps.Function;
    list_windows: ListWindows.Function;
    get_window: GetWindow.Function;
    launch_app: Window2.LaunchApp.Function;
    get_window_state: GetWindowState.Function;
    click: Click.Function;
    move: Move.Function;
    drag: WindowAction<Window2.Drag.Function>;
    scroll: Scroll.Function;
    press_key: WindowAction<Window2.PressKey.Function>;
    /** Activate the window and type into its focused control. */
    type_text: WindowAction<Window2.TypeText.Function>;
    paste: WindowAction<Mac.Paste.Function>;
    select_text: WindowAction<Mac.SelectText.Function>;
    set_value: WindowAction<Window2.SetValue.Function>;
    /** Use activate_window when an element advertises Raise. */
    perform_secondary_action: WindowAction<Window2.PerformSecondaryAction.Function>;
    /** Explicitly bring this window to the foreground. */
    activate_window: WindowAction<Window2.ActivateWindow.Function>;
    start_audio_recording?: Window2.StartAudioRecording.Function;
    stop_audio_recording?: Window2.StopAudioRecording.Function;
}
export {};
