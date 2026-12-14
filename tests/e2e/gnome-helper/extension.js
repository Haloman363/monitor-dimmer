// Only for the headless test session: lets the script call Shell.Eval and Shell.Screenshot.
export default class {
    enable() {
        global.context.unsafe_mode = true;
    }

    disable() {
        global.context.unsafe_mode = false;
    }
}
