# USB controller identification

The [controller test](guide.md#test-a-usb-controller) uses the operating system's current input state. A matching USB ID alone identifies a possible device. The driver must expose one matching controller for a reading to appear. Button numbers and axes are local to the driver. They cannot identify physical assignment addresses or onboard slots.

## Connections without a settings editor

These hexadecimal product IDs use vendor ID `1532`. The evidence covers device identity and connection type. The input test has been checked with simulated readings. Individual controllers still need physical verification.

| Product IDs | Models | Identification evidence |
| --- | --- | --- |
| 0300 | Hydra | [SDL controller database](https://github.com/libsdl-org/SDL/blob/main/src/joystick/SDL_gamepad_db.h#L263), [Hydra guide](https://dl.razerzone.com/master-guides/Hydra/HydraOMG-ENG.pdf#page=3) |
| 0401, 0402 | Panthera in PS4 and PS3 modes | [SDL mode IDs](https://github.com/libsdl-org/SDL/blob/main/src/joystick/SDL_gamepad_db.h#L264-L265), [Panthera guide](https://dl.razerzone.com/master-guides/Panthera/Panthera-OMG-EN.pdf#page=7) |
| 0705 | Raiju Mobile over USB | [Raiju Mobile guide](https://dl.razerzone.com/master-guides/RaijuMobile/Razer%20Raiju%20Mobile%20Online%20Master%20Guide%20-%20ENG.pdf), [SDL USB entry](https://github.com/libsdl-org/SDL/blob/main/src/joystick/SDL_gamepad_db.h#L457), [transport IDs](https://www.pcgamingwiki.com/wiki/Controller%3ARazer_Raiju_Mobile) |
| 0900 | Serval over USB | [Serval guide](https://dl.razerzone.com/master-guides/Serval/ServalOMG-ENG.pdf#page=11), [SDL USB and Bluetooth entries](https://github.com/libsdl-org/SDL/blob/main/src/joystick/SDL_gamepad_db.h#L724-L725). The two transports share this ID. |
| 0A00, 0A03, 0A14, 0A15 | Atrox for Xbox One, Wildcat, Wolverine Ultimate, Wolverine Tournament Edition | [SDL Xbox One controller list](https://github.com/libsdl-org/SDL/blob/main/src/joystick/controller_list.h#L447-L450) |
| 0A29 | Wolverine V2 | [Linux xpad device table](https://github.com/torvalds/linux/blob/master/drivers/input/joystick/xpad.c#L281) |
| 0A2E | Wolverine V2 Chroma | [Community USB descriptor report](https://steamcommunity.com/groups/SteamClientBeta/discussions/0/5946473955227611618/), [PCGamingWiki](https://www.pcgamingwiki.com/wiki/Controller%3ARazer_Wolverine_V2) |
| 1000, 1004, 1007, 1008, 1100 | Raiju, Raiju Ultimate, Raiju Tournament Edition, Panthera Evo, Raion Fightpad | [SDL PlayStation controller list](https://github.com/libsdl-org/SDL/blob/main/src/joystick/controller_list.h#L154-L160). The Bluetooth IDs 1009 and 100A are excluded. |
| 100B, 100C | Wolverine V2 Pro in PS5 mode, cable and receiver | [SDL wired and wireless IDs](https://github.com/libsdl-org/SDL/blob/4994654d4f2d5c96a0faa972ebbb6c653f939d56/src/joystick/usb_ids.h#L106-L107) |
| 1010, 1011 | Wolverine V2 Pro in PC mode, cable and receiver | [SDL alternate mode IDs](https://github.com/libsdl-org/SDL/blob/4994654d4f2d5c96a0faa972ebbb6c653f939d56/src/joystick/usb_ids.h#L108-L109), [Wolverine V2 Pro mode switches](https://dl.razerzone.com/master-guides/WolverineV2Pro/RazerWolverineV2Pro-en.pdf#page=4) |

The Wolverine V2 Pro has separate switches for PS5 or PC mode and for wired or wireless use. The two PC IDs are **identification only**. They have no input test or settings editor in UnSynapsed.

## How a controller is selected

- **Windows** requires one matching physical unit and one [RawGameController](https://learn.microsoft.com/en-us/windows/uwp/gaming/raw-game-controller). The test checks the application-specific [NonRoamableId](https://learn.microsoft.com/en-us/uwp/api/windows.gaming.input.rawgamecontroller.nonroamableid) again before each reading. It never guesses an XInput slot.
- **Linux** checks the USB parent, input node, vendor and product, then requires a separate [gamepad or joystick](https://docs.kernel.org/input/gamepad.html) button collection. It reads current button states and absolute axes with [evdev queries](https://github.com/torvalds/linux/blob/master/include/uapi/linux/input.h#L161) and leaves the controller available to other applications.
- **macOS** requires existing Input Monitoring permission and one USB joystick or gamepad collection under the selected device. Shared access uses [IOHIDDeviceGetValue](https://github.com/apple-oss-distributions/IOKitUser/blob/main/hid.subproj/IOHIDDevice.h#L495-L512) only for absolute input elements. Output and feature reports are excluded.
