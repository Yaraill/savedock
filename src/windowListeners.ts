import { listen, type UnlistenFn } from "@tauri-apps/api/event";

export function windowListeners(subscribe = listen) {
  let active = true;
  const stops: UnlistenFn[] = [];
  return {
    async register<T>(name: string, handler: (payload: T) => void) {
      const stop = await subscribe<T>(name, ({ payload }) => {
        if (active) handler(payload);
      });
      if (active) stops.push(stop);
      else stop();
    },
    close() {
      active = false;
      for (const stop of stops.splice(0)) stop();
    },
  };
}
