#!/usr/bin/env python3
"""Writes the permanent M16 scale walkthroughs into docs/wiring/archive/.

One shared set of steps, filled in per combination (measuring module, load
cell, terminal names, masses), so the instructions are written once:

    python scripts/wiring/gen-scale-walkthroughs.py [--check]

--check compares with the files on disk and changes nothing. Each written
file gets a fresh updatedAt; an unchanged one keeps its own.

Facts come from the vendor pages and libraries named in
docs/reports/M16-scales.md. Every connection is unverified: no part of this
is on the bench.
"""

import datetime
import json
import pathlib
import sys

ROOT = pathlib.Path(__file__).resolve().parents[2]
# Archived 2026-12-27 at the owner's request: Bench Wiring lists only
# docs/wiring/, so these stay out of its list until one is in use again.
OUT = ROOT / "docs" / "wiring" / "archive"
CREATED = "2026-12-27T00:00:00.000Z"


def t(en, ru):
    return {"en": en, "ru": ru}


# DevKitM-1 I2C pins, from the board profile (as the existing scale walkthrough).
ESP = {"gnd": "esp:J1.1", "3v3": "esp:J1.2", "scl": "esp:J1.4", "sda": "esp:J1.5"}
COLOURS = {"gnd": "#111827", "3v3": "#dc2626", "sda": "#2563eb", "scl": "#eab308"}

NAU_HEADER = ["VIN", "GND", "SCL", "SDA"]
KIT_HEADER = ["VCC", "GND", "SCL", "SDA"]

COMBOS = [
    {
        "slug": "scale-nau7802-4540-connect-calibrate",
        "cell_type": 'loadCell4540',
        "module": "nau7802",
        "cell": "Adafruit 4540, 1 kg",
        "rated_g": 1000,
        "reference_g": 500,
        "loads_g": [100, 200, 500],
        "colours": t("red E+, black E-, green A+, white A- (as Adafruit wires it)",
                     "красный E+, чёрный E-, зелёный A+, белый A- (как подключает Adafruit)"),
        "dims": t("80.0 x 12.7 x 12.7 mm, 29 g (Adafruit); holes and threads not published: measure the delivered cell",
                  "80,0 x 12,7 x 12,7 мм, 29 г (Adafruit); отверстия и резьба не опубликованы: измерьте полученный датчик"),
    },
    {
        "slug": "scale-nau7802-4541-connect-calibrate",
        "cell_type": 'loadCell4541',
        "module": "nau7802",
        "cell": "Adafruit 4541, 5 kg",
        "rated_g": 5000,
        "reference_g": 2000,
        "loads_g": [500, 1000, 2000],
        "colours": t("red E+, black E-, green A+, white A- (as Adafruit wires a cell; this page does not list them)",
                     "красный E+, чёрный E-, зелёный A+, белый A- (как Adafruit подключает датчик; на странице товара не указано)"),
        "dims": t("75 x 12.7 x 12.7 mm, four M4 holes (pairs 10 mm apart, 44 mm between the inner ones), 200 mm cable (Adafruit drawing)",
                  "75 x 12,7 x 12,7 мм, четыре отверстия M4 (пары по 10 мм, 44 мм между внутренними), кабель 200 мм (чертёж Adafruit)"),
    },
    {
        "slug": "scale-nau7802-tal220b-connect-calibrate",
        "cell_type": 'tal220b',
        "module": "nau7802",
        "cell": "SparkFun TAL220B (SEN-14729), 5 kg",
        "rated_g": 5000,
        "reference_g": 2000,
        "loads_g": [500, 1000, 2000],
        "colours": t("red Exc+ to E+, black Exc- to E-, green Sig+ to A+, white Sig- to A- (SparkFun)",
                     "красный Exc+ на E+, чёрный Exc- на E-, зелёный Sig+ на A+, белый Sig- на A- (SparkFun)"),
        "dims": t("55 x 12.7 x 12.7 mm, two M5 holes 40 mm apart, 200 mm cable; 1000 Ω bridge, 3-10 V excitation, safe overload 120 % (TAL220B datasheet)",
                  "55 x 12,7 x 12,7 мм, два отверстия M5 с шагом 40 мм, кабель 200 мм; мост 1000 Ом, возбуждение 3-10 В, безопасная перегрузка 120 % (даташит TAL220B)"),
    },
    {
        "slug": "scale-kit0176-connect-calibrate",
        "cell_type": None,
        "module": "kit0176",
        "cell": "DFRobot KIT0176 cell, 1 kg",
        "rated_g": 1000,
        "reference_g": 500,
        "loads_g": [100, 200, 500],
        "colours": t("red E+, black E-, white S-, green S+ (DFRobot wiki pinout)",
                     "красный E+, чёрный E-, белый S-, зелёный S+ (распиновка вики DFRobot)"),
        "dims": t("assembled kit 120 x 100 x 30 mm, board 31 x 37 mm (DFRobot)",
                  "собранный комплект 120 x 100 x 30 мм, плата 31 x 37 мм (DFRobot)"),
    },
]


def step(title, power, instruction, expected, stop):
    return {"title": title, "power": power, "instruction": instruction,
            "expected": expected, "stop": stop, "leads": []}


def steps(c):
    kit = c["module"] == "kit0176"
    module = "KIT0176" if kit else "Adafruit NAU7802 (4538)"
    rated, ref = c["rated_g"], c["reference_g"]
    loads = ", ".join(f"{g} g" for g in c["loads_g"])
    out = [
        step(t("Remove power", "Снимите питание"), "off",
             t("Unplug USB and every supply. The pump stays disconnected for the whole procedure.",
               "Отключите USB и все источники питания. Насос остаётся отключённым на всё время процедуры."),
             t("No LED lit; 0 V on 3V3.", "Светодиоды не горят; на 3V3 0 В."),
             t("Any voltage: find the remaining supply first.", "Есть напряжение: сначала найдите оставшийся источник.")),
        step(t("Check the parts in hand", "Проверьте детали"), "off",
             t(f"{module} and the load cell {c['cell']} ({c['dims']['en']}). Read the labels printed on the module and compare with this diagram"
               + ("." if kit else "; for a second load cell the board must be rev C with a 6-pin terminal (B+/B-)."),
               f"{module} и тензодатчик {c['cell']} ({c['dims']['ru']}). Прочитайте подписи на модуле и сверьте со схемой"
               + ("." if kit else "; для второго тензодатчика нужна плата rev C с 6-контактной клеммой (B+/B-).")),
             t("Every label found.", "Все подписи найдены."),
             t("A label differs or is missing: stop and update this walkthrough.", "Подпись другая или отсутствует: остановитесь и исправьте walkthrough.")),
        step(t("Mount the load cell", "Закрепите тензодатчик"), "off",
             t("Screw one end of the bar to the base and the other to the platform, with spacers so the bar can bend. Load in the direction of the arrow on the bar. Only the fixed end touches the base.",
               "Прикрутите один конец балки к основанию, другой к платформе, с проставками, чтобы балка могла изгибаться. Нагрузка по стрелке на балке. Основания касается только закреплённый конец."),
             t("The platform moves only by bending the bar; nothing rubs.", "Платформа смещается только за счёт изгиба балки; ничего не трётся."),
             t("The platform touches the base or the cable is pulled: fix the mount first.", "Платформа касается основания или натянут кабель: сначала исправьте крепление.")),
        step(t("Weigh the platform", "Взвесьте платформу"), "off",
             t(f"Weigh the platform alone on a kitchen scale and note it. The cell carries the platform: the reference mass plus the platform must stay below {rated} g.",
               f"Взвесьте платформу отдельно на кухонных весах и запишите массу. Тензодатчик несёт и платформу: эталон вместе с платформой должен быть меньше {rated} г."),
             t(f"Platform mass known; {ref} g plus the platform is below {rated} g.", f"Масса платформы известна; {ref} г вместе с платформой меньше {rated} г."),
             t("Too heavy: use a lighter platform or a smaller reference.", "Слишком тяжело: возьмите платформу легче или эталон меньше.")),
        step(t("Wire the load cell", "Подключите тензодатчик"), "off",
             t(f"To the {'kit board' if kit else 'terminal'}: {c['colours']['en']}. Colours are not universal: follow the cell's own label if it differs.",
               f"К {'плате комплекта' if kit else 'клемме'}: {c['colours']['ru']}. Цвета не универсальны: если на датчике указано иначе, следуйте его маркировке."),
             t("Four wires tight, no bare copper touching.", "Четыре провода зажаты, оголённые жилы не касаются друг друга."),
             t("Unsure which wire is which: stop.", "Непонятно, какой провод какой: остановитесь.")),
    ]
    if not kit:
        out.append(step(t("Check the excitation load", "Проверьте нагрузку на возбуждение"), "off",
                        t("Measure E+ to E- of the cell with the meter (resistance). One bridge is fine; two bridges on channels A and B share E+, which must stay below 10 mA (NAU7802 datasheet): E+ / (R1 parallel R2) below 10 mA at the chosen excitation.",
                          "Измерьте сопротивление между E+ и E- датчика мультиметром. Один мост допустим; два моста на каналах A и B делят E+, ток через него должен быть меньше 10 мА (даташит NAU7802): напряжение E+ / (R1 параллельно R2) меньше 10 мА при выбранном возбуждении."),
                        t("Resistance recorded; current below 10 mA.", "Сопротивление записано; ток меньше 10 мА."),
                        t("Above 10 mA: one cell only, or a lower excitation.", "Больше 10 мА: только один датчик или меньшее возбуждение.")))
    else:
        out.append(step(t("Set the address", "Задайте адрес"), "off",
                        t("Set A0/A1 for 0x64, 0x65, 0x66 or 0x67, one address per kit on the bus. A new address takes effect after a power cycle.",
                          "Установите A0/A1 на 0x64, 0x65, 0x66 или 0x67, у каждого комплекта на шине свой адрес. Новый адрес действует после выключения и включения питания."),
                        t("Address noted for the Hub plan.", "Адрес записан для плана в Хабе."),
                        t("Two kits with one address: change one.", "Два комплекта с одним адресом: измените один.")))
    out += [
        step(t("Wire the I2C bus", "Подключите шину I2C"), "off",
             t("GND to GND, 3V3 to " + ("VCC" if kit else "VIN") + ", SDA to GPIO3, SCL to GPIO2 (DevKitM-1 profile). The module shares the bus with an INA260 or the OLED.",
               "GND к GND, 3V3 к " + ("VCC" if kit else "VIN") + ", SDA к GPIO3, SCL к GPIO2 (профиль DevKitM-1). Модуль делит шину с INA260 или OLED."),
             t("Four wires as drawn.", "Четыре провода, как на схеме."),
             t("A wire on 5 V: stop, the ESP32-C3 is a 3.3 V part.", "Провод на 5 В: остановитесь, ESP32-C3 работает от 3,3 В.")),
        step(t("Power on and add the scale", "Включите и добавьте весы"), "on",
             t("Run the hardware status check, then power the Node. In the Hub: Devices, the Node, Components: add " + ("DFRobot KIT0176 with its address" if kit else "the NAU7802 (channel 1; channel 2 for a second cell)") + ", apply. Then the scale's page: role, load cell and platform mass.",
               "Выполните проверку состояния оборудования, затем включите Узел. В Хабе: Устройства, Узел, Компоненты: добавьте " + ("DFRobot KIT0176 с его адресом" if kit else "NAU7802 (канал 1; канал 2 для второго датчика)") + ", примените. Затем на странице весов: роль, тензодатчик и масса платформы."),
             t("The Node confirms the plan; raw counts appear and change when the platform is pressed.", "Узел подтверждает план; появляются сырые отсчёты, они меняются при нажатии на платформу."),
             t("No raw counts or a fault: power off and check the wiring.", "Нет сырых отсчётов или ошибка: снимите питание и проверьте проводку.")),
        step(t("Zero and reference", "Ноль и эталон"), "on",
             t(f"Empty platform: set the zero. Place the {ref} g reference in the middle of the platform, wait for a still reading, record it, check the preview and accept.",
               f"Пустая платформа: установите ноль. Положите эталон {ref} г в центр платформы, дождитесь стабильных показаний, запишите, проверьте предпросмотр и примите."),
             t("Calibration accepted for this unit.", "Калибровка принята для этого экземпляра."),
             t("Too small, noisy or invalid: fix the mount or use a heavier reference within the rating.", "Слишком мало, шумно или неверно: исправьте крепление или возьмите эталон тяжелее в пределах номинала.")),
        step(t("Check several known loads", "Проверьте несколько известных грузов"), "on",
             t(f"Check with known masses one after the other: {loads}. Each must pass the Hub's check.",
               f"Проверьте известными массами по очереди: {loads}. Каждая должна пройти проверку Хаба."),
             t("Every check passes.", "Каждая проверка проходит."),
             t("A check fails: calibrate again; a cell that stays out of tolerance is damaged or mounted wrong.", "Проверка не проходит: откалибруйте заново; если датчик остаётся вне допуска, он повреждён или неправильно закреплён.")),
        step(t("Stability and tare", "Стабильность и tare"), "on",
             t("Leave the platform alone for a minute: the readings must stay still. Put the empty container on and press Tare: only the net zero moves, the calibration stays.",
               "Не трогайте платформу минуту: показания должны быть стабильны. Поставьте пустую ёмкость и нажмите Tare: смещается только ноль нетто, калибровка не меняется."),
             t("Still readings; net 0 g with the container.", "Показания стабильны; нетто 0 г с ёмкостью."),
             t("Unstable: draughts, vibration or a rubbing platform.", "Нестабильно: сквозняк, вибрация или трение платформы.")),
    ]
    if kit:
        out.append(step(t("Leave the module buttons alone", "Не нажимайте кнопки модуля"), "on",
                        t("RST and CAL on the kit do not change the Hub's calibration. A press is recorded and the Hub asks for a check with a known mass.",
                          "Кнопки RST и CAL на комплекте не меняют калибровку в Хабе. Нажатие записывается, и Хаб просит проверить калибровку известной массой."),
                        t("No module event, or a passed check after one.", "Нет событий модуля или после события пройдена проверка."),
                        t("A check stays open: verify with a known mass.", "Проверка остаётся открытой: проверьте известной массой.")))
    out.append(step(t("Finish", "Завершение"), "on",
                    t("The scale is a monitoring input only. Record on the bench what was really wired and measured; this walkthrough stays unverified until then.",
                      "Весы только наблюдают. Запишите на стенде, что реально подключено и измерено; до тех пор walkthrough остаётся непроверенным."),
                    t("Results recorded.", "Результаты записаны."),
                    t("Anything differs from the drawing: update the walkthrough first.", "Что-то отличается от схемы: сначала исправьте walkthrough.")))
    return out


def walkthrough(c):
    kit = c["module"] == "kit0176"
    module = "DFRobot KIT0176" if kit else "Adafruit NAU7802 (4538)"
    # Bench Wiring part types (its own catalog); the KIT0176's built-in cell
    # has no type of its own, so it stays a labelled header.
    devices = [
        {"id": "esp", "name": "D01-N01 C3 Odin", "type": "esp", "x": 60, "y": 60,
         "label": t("ESP32-C3 board #1", "ESP32-C3 плата №1"), "evidence": "unverified"},
        {"id": "mod", "type": c["module"], "x": 560, "y": 80,
         "label": t(module, module)},
    ]
    # Bench Wiring takes `evidence` only on mounted parts; the wires carry it.
    if c["module"] == "nau7802":
        devices[1]["evidence"] = "unverified"
    if c["cell_type"]:
        devices.append({"id": "cell", "type": c["cell_type"], "x": 760, "y": 320,
                        "label": t(f"Load cell {c['cell']}", f"Тензодатчик {c['cell']}")})
    else:
        devices.append({"id": "cell", "type": "pinHeader", "ways": 4, "x": 980, "y": 420,
                        "label": t("KIT0176 load cell · red, black, white, green (no Bench Wiring type)",
                                   "Тензодатчик KIT0176 · красный, чёрный, белый, зелёный (типа в Bench Wiring нет)"),
                        "evidence": "unverified"})
    supply = "VCC" if kit else "VIN"
    i2c = {"gnd": "GND", "3v3": supply, "scl": "SCL", "sda": "SDA"}
    wires = [
        {"id": f"w-{n}", "from": ESP[n], "to": f"mod:{i2c[n]}", "color": COLOURS[n], "kind": "circuit",
         "label": t(f"{n.upper()}", f"{n.upper()}"), "evidence": "unverified"}
        for n in ("gnd", "3v3", "sda", "scl")
    ]
    sig_p, sig_n = ("S+", "S-") if kit else ("A+", "A-")
    cell_wires = [("red", "#dc2626", "E+", "E+", 1), ("black", "#111827", "E-", "E-", 2),
                  ("green", "#16a34a", "S+", sig_p, 4), ("white", "#e5e7eb", "S-", sig_n, 3)]
    for name, colour, cell_pin, mod_pin, way in cell_wires:
        end = f"cell:{cell_pin}" if c["cell_type"] else f"cell:{way}a"
        wires.append({"id": f"w-cell-{name}", "from": end, "to": f"mod:{mod_pin}",
                      "color": colour, "kind": "circuit", "label": t(f"{name} · {mod_pin}", f"{name} · {mod_pin}"),
                      "evidence": "unverified"})
    warnings = [
        t("A scale is never a safety input and never a reason to water. Do not connect or power the pump during this procedure.",
          "Весы никогда не являются safety-входом и не причиной для полива. Не подключайте и не включайте насос во время этой процедуры."),
        t(f"Rated load {c['rated_g']} g including the platform. Choose reference masses below it.",
          f"Номинальная нагрузка {c['rated_g']} г вместе с платформой. Эталоны выбирайте меньше неё."),
        t("SCL is GPIO2, a strapping pin of the ESP32-C3: the I2C pull-ups keep it high at reset, so add no pull-down on the bus.",
          "SCL это GPIO2, strapping-вывод ESP32-C3: подтяжки I2C держат его высоким при сбросе, не добавляйте на шину подтяжку к земле."),
        t("Driver tested on a simulated bus only; nothing here is hardware verified.",
          "Драйвер проверен только на имитации шины; ничего здесь не проверено на оборудовании."),
    ]
    if kit:
        warnings.append(t("The kit has no documented power-down: it stays on. Power it from 3.3 V only: its I2C pull-ups go to VCC, so 5 V would reach the ESP32-C3 pins.",
                          "Отключение питания комплекта не документировано: он всегда включён. Питайте его только от 3,3 В: подтяжки I2C комплекта идут к VCC, и при 5 В это напряжение попадёт на выводы ESP32-C3."))
    return {
        "version": 1,
        "kind": "walkthrough",
        "title": t(f"M16 · Scale {module} + {c['cell']}: connect and calibrate",
                   f"M16 · Весы {module} + {c['cell']}: подключение и калибровка"),
        "verification": t("Proposed · not wired, not measured. These parts are not in the inventory yet.",
                          "Предложено · не собрано и не измерено. Этих деталей пока нет в инвентаре."),
        "description": t(f"{module} on the I2C bus of ESP32-C3 board #1 and the load cell {c['cell']}. The Node sends raw counts; the Hub calibrates each physical unit. Pins from the DevKitM-1 profile and the vendor's pin names; every connection unverified.",
                         f"{module} на шине I2C платы ESP32-C3 №1 и тензодатчик {c['cell']}. Узел передаёт сырые отсчёты; Хаб калибрует каждый физический экземпляр. Выводы по профилю DevKitM-1 и названиям производителя; все соединения не проверены."),
        "power": "off",
        "devices": devices,
        "wires": wires,
        "steps": steps(c),
        "warnings": warnings,
        "requiredNets": [],
        "derivedFrom": "/diagrams/current-bench-state",
        "reviewRequired": True,
        "createdAt": CREATED,
    }


def main():
    check = "--check" in sys.argv[1:]
    now = datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%S.000Z")
    stale = []
    for c in COMBOS:
        path = OUT / f"{c['slug']}.json"
        body = walkthrough(c)
        old = json.loads(path.read_text(encoding="utf-8")) if path.exists() else None
        same = old is not None and {k: v for k, v in old.items() if k != "updatedAt"} == body
        if same:
            continue
        stale.append(path.name)
        if not check:
            body["updatedAt"] = now
            path.write_bytes((json.dumps(body, ensure_ascii=False, indent=2) + "\n").encode("utf-8"))
    if check and stale:
        print("out of date:", ", ".join(stale))
        return 1
    print(("checked" if check else "written") + f": {len(COMBOS)} walkthroughs, {len(stale)} changed")
    return 0


if __name__ == "__main__":
    sys.exit(main())
