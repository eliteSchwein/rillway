import QtQuick
import Quickshell.Io
import qs.Services
import qs.Modules.Plugins

// Applications only accept actions from the program that provides the notification service.
PluginComponent {
    IpcHandler {
        target: "rillway"

        function ping(): string {
            return "ready";
        }

        // The identifier follows an equals sign, so that it is never mistaken for an option.
        function invoke(id: int, identifier: string): string {
            const wrapper = NotificationService.allWrappers.find(w => w?.notification?.id === id);
            const action = wrapper?.actions.find(a => "=" + a.identifier === identifier);
            if (!action)
                return "not found";
            action.invoke();
            return "ok";
        }
    }
}
