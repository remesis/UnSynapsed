# USB case lighting

| USB ID | Product | What to expect |
| --- | --- | --- |
| `1532:0F0E` | Chroma PC Case Lighting Kit | Live brightness and supported quick effects for the kit. Studio can select individual lights on two 16-LED strips when the kit reports custom frame support. |
| `1532:0F0C` | NZXT S340 Elite | Identification only. UnSynapsed does not send lighting commands to this chassis. |

For the kit, open **Devices → Lighting**. The quick controls affect both strips together. In Studio, **Port 1** selects the lower row and **Port 2** selects the upper row. Each row runs from the first LED on the left to the sixteenth on the right. The diagram shows connector order. The physical placement depends on how you installed the strips.

The live effect and brightness must be readable before Studio can take over. Stop playback to restore them. If the current mode belongs to another lighting app, stop that app first. The kit has no onboard profile controls in UnSynapsed.

## Evidence and scope

- [Razer HIDClass 6.2.9200.16549](https://www.catalog.update.microsoft.com/ScopedViewInline.aspx?updateid=707093fe-5377-4fc2-9d9f-381293199543) names both devices in `rz0f0cdev.inf` and `rz0f0edev.inf`. Each identifies USB interface 2. A matching interface alone cannot establish a lighting protocol.
- Razer Synapse 3 configuration data `3.5.0930.091604` places product 3854 in the Chroma Box family. Its `DeviceRegionData.xml` lists only two regions beginning at `80000001` in hexadecimal. The shared `PID0f0e_EID00_00.dat` template includes four strips. Only its first two regions apply to this product. Their visual cells occupy columns 16 through 31, on rows 1 and 0 respectively.
- OpenRGB identifies the [exact USB ID](https://github.com/CalcProgrammer1/OpenRGB/blob/68d357ca6d6ba8c088170236ca9dfc53f3c5a045/Controllers/RazerController/RazerDevices.h#L262), [HID collection](https://github.com/CalcProgrammer1/OpenRGB/blob/68d357ca6d6ba8c088170236ca9dfc53f3c5a045/Controllers/RazerController/RazerControllerDetect.cpp#L469) and [two-row extended matrix](https://github.com/CalcProgrammer1/OpenRGB/blob/68d357ca6d6ba8c088170236ca9dfc53f3c5a045/Controllers/RazerController/RazerDevices.cpp#L9177-L9221). Its controller describes the [row order](https://github.com/CalcProgrammer1/OpenRGB/blob/68d357ca6d6ba8c088170236ca9dfc53f3c5a045/Controllers/RazerController/RazerController/RazerController.cpp#L207-L259), [RGB packets](https://github.com/CalcProgrammer1/OpenRGB/blob/68d357ca6d6ba8c088170236ca9dfc53f3c5a045/Controllers/RazerController/RazerController/RazerController.cpp#L795-L810) and [activation size](https://github.com/CalcProgrammer1/OpenRGB/blob/68d357ca6d6ba8c088170236ca9dfc53f3c5a045/Controllers/RazerController/RazerController/RazerController.cpp#L933-L943).
- The kit requires HID usage `01:02` on interface 2 and transaction `3F`. Synapse's `getChromaRegionIDList` reads five bytes per region from `0F/80`. They give the ID, update rate, color type, width and height. The kit must report one RGB backlight with ID 5, 16 columns and 2 rows.
- Quick effects are limited to the subset of Off, Static, Breathing, Spectrum Cycling and Wave advertised by `0F/81`. Studio checks the current effect (`0F/82`) and brightness (`0F/84`). Custom mode requires effect 8 and stages both rows before a 12-byte activation. Firmware can confirm the mode, but the individual RGB values cannot be read back.
- Synapse's `PID0f0c_EID00_00.dat` gives visual positions for the NZXT case. It leaves the transaction, output addresses and activation sequence unverified. The [original S340 announcement](https://www.razer.com/newsroom/product-news/razer-announces-custom-designed-nzxt-s340-case) describes a different chassis.

[Simulated kit tests](../crates/engine/src/catalog/scenes/matrix/case_kit.rs) check placement, packet boundaries, changed claims, lost replies and restoration. Physical testing remains open.
