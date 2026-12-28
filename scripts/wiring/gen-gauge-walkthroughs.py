#!/usr/bin/env python3
"""Writes the permanent battery gauge walkthroughs into docs/wiring/archive/ (ADR-036).

Three gauge modules (DFRobot DFR0563, SparkFun Battery Babysitter, DFRobot
DFR0528 UPS HAT) on three boards (ESP32-C3-DevKitM-1, FireBeetle 2 ESP32-C6,
Raspberry Pi Pico 2 W), with the planned LaskaKit 6060100 cell:

    python scripts/wiring/gen-gauge-walkthroughs.py [--check]

--check compares with the files on disk and changes nothing. Each written
file gets a fresh updatedAt; an unchanged one keeps its own.

Pins: the board tables in crates/board-resources and the Bench Wiring part
pins. Module facts: docs/hardware/battery-gauges.md. Nothing here is wired or
measured; every connection is unverified.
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


COLOURS = {"gnd": "#111827", "3v3": "#dc2626", "sda": "#2563eb", "scl": "#eab308",
           "bat": "#f97316", "batn": "#111827", "pwr": "#b91c1c"}

# Board pins (Bench Wiring ids) and the facts the steps need.
BOARDS = {
    "esp32c3": {
        "type": "esp", "id": "esp", "name": "ESP32-C3-DevKitM-1",
        "gnd": "esp:J1.1", "3v3": "esp:J1.2", "scl": "esp:J1.4", "sda": "esp:J1.5",
        "supply": "esp:J1.13", "supply_name": "5V", "gnd2": "esp:J1.15",
        "i2c": t("SDA GPIO3, SCL GPIO2 (DevKitM-1 profile); GPIO2 is a strapping pin, the pull-ups keep it high",
                 "SDA GPIO3, SCL GPIO2 (профиль DevKitM-1); GPIO2 это strapping-вывод, подтяжки держат его высоким"),
        "supply_note": t("Espressif: USB, the 5V/GND pins and the 3V3/GND pins are three mutually exclusive supplies (ESP32-C3-DevKitM-1 user guide). A diode does not make them combinable: feed the 5V pin only through a link that is opened before USB is plugged in, and never both. A bare cell goes through a 5 V converter (TPS63070 in the catalog): on 5V directly the board's 3.3 V LDO holds only while the cell is well above 3.3 V plus its dropout.",
                         "Espressif: USB, выводы 5V/GND и 3V3/GND это три взаимоисключающих источника питания (руководство ESP32-C3-DevKitM-1). Диод не делает их совместимыми: подавайте питание на 5V только через перемычку, которую размыкают перед подключением USB, и никогда одновременно. Одиночная ячейка подключается через преобразователь на 5 В (TPS63070 в каталоге): напрямую на 5V LDO 3,3 В платы держит напряжение, только пока ячейка заметно выше 3,3 В плюс падение на нём."),
        "or_diode": False,
        "own_charger": False,
    },
    "esp32c6": {
        "type": "esp32c6firebeetle", "id": "fb", "name": "FireBeetle 2 ESP32-C6",
        "gnd": "fb:P1.3", "3v3": "fb:P1.2", "scl": "fb:P1.4", "sda": "fb:P1.5",
        "supply": "fb:P1.1", "supply_name": "VIN", "gnd2": "fb:P2.4",
        "i2c": t("SDA GPIO19, SCL GPIO20 (FireBeetle 2 ESP32-C6 profile, pin map not physically verified)",
                 "SDA GPIO19, SCL GPIO20 (профиль FireBeetle 2 ESP32-C6, карта выводов физически не проверена)"),
        "supply_note": t("The FireBeetle runs from USB-C, from VIN (5 V DC or a 5 V panel) or from a cell on its BAT socket with its own charger (up to 0.5 A, CN3165): a cell on BAT with USB connected is the board's designed use. No schematic of the board was found, so how USB and VIN are joined is unknown: treat them as mutually exclusive and open the link to VIN before plugging USB in. Never a second charger on the same cell.",
                         "FireBeetle питается от USB-C, от VIN (5 В или панель 5 В) или от ячейки на гнезде BAT со своим зарядником (до 0,5 А, CN3165): ячейка на BAT вместе с USB это штатный режим платы. Схема платы не найдена, поэтому как соединены USB и VIN, неизвестно: считайте их взаимоисключающими и размыкайте перемычку на VIN перед подключением USB. Никогда второй зарядник на ту же ячейку."),
        "or_diode": False,
        "own_charger": True,
    },
    "pico2w": {
        "type": "rp2350w", "id": "pico", "name": "Raspberry Pi Pico 2 W",
        "gnd": "pico:8", "3v3": "pico:36", "scl": "pico:7", "sda": "pico:6",
        "supply": "pico:39", "supply_name": "VSYS", "gnd2": "pico:38",
        "i2c": t("SDA GP4 (pin 6), SCL GP5 (pin 7), 3V3(OUT) pin 36, VSYS pin 39 (Pico 2 W profile and datasheet)",
                 "SDA GP4 (вывод 6), SCL GP5 (вывод 7), 3V3(OUT) вывод 36, VSYS вывод 39 (профиль Pico 2 W и даташит)"),
        "supply_note": t("VSYS takes 1.8-5.5 V. USB reaches VSYS through the board's Schottky diode D1; a second source goes in through its own Schottky diode, so the higher one feeds the board and neither feeds the other (Pico 2 W datasheet, Powering). Keep 3V3(OUT) loads under 300 mA. GPIOs are 3.3 V only.",
                         "VSYS принимает 1,8-5,5 В. USB приходит на VSYS через диод Шоттки D1 платы; второй источник подключается через свой диод Шоттки, тогда питает более высокий, и ни один не питает другой (даташит Pico 2 W, раздел о питании). Нагрузка на 3V3(OUT) до 300 мА. GPIO только 3,3 В."),
        "or_diode": True,
        "own_charger": False,
    },
}

MODULES = {
    "dfr0563": {
        "slug": "dfr0563", "name": "DFRobot DFR0563 (MAX17043)", "model": "dfr0563",
        "pins": ["VCC", "GND", "SCL", "SDA", "BAT IN +", "BAT IN -"],
        "monitor_only": True,
    },
    "babysitter": {
        "slug": "babysitter", "name": "SparkFun Battery Babysitter (BQ27441-G1A + BQ24075)", "model": "sparkfun-battery-babysitter",
        "pins": ["VPU", "GND", "SCL", "SDA", "BATT +", "BATT -", "OUT", "GND (out)"],
        "monitor_only": False,
    },
    "dfr0528": {
        "slug": "dfr0528", "name": "DFRobot DFR0528 UPS HAT", "model": "dfr0528",
        "monitor_only": False,
    },
}


# The Babysitter's gauge counts only the current through its own sense
# resistor, and the FireBeetle has its own charger and no supply input for a
# 3.0-4.2 V power path (VIN is the 5 V input of that charger): use the
# DFR0563 there, which only senses the cell on the board's BAT socket.
UNSUPPORTED = {("babysitter", "esp32c6")}


def step(title, power, instruction, expected, stop):
    return {"title": title, "power": power, "instruction": instruction,
            "expected": expected, "stop": stop, "leads": []}


def wire(i, frm, to, colour, en, ru, kind="circuit"):
    return {"id": i, "from": frm, "to": to, "color": colour, "kind": kind,
            "label": t(en, ru), "evidence": "unverified"}


def layout(m, b):
    """Devices and wires of one combination."""
    board = BOARDS[b]
    bid = board["id"]
    devices = [
        {"id": bid, "type": board["type"], "x": 60, "y": 60,
         "label": t(f"{board['name']} (Node, planned)", f"{board['name']} (Узел, план)"), "evidence": "unverified"},
        {"id": "cell", "type": "rechargeableBattery", "x": 980, "y": 520, "variant": {"profile": "LA123067"},
         "label": t("LaskaKit 6060100, 5000 mAh, 1S LiPo, JST-PH 2.0 (planned, not bought; polarity not checked)",
                    "LaskaKit 6060100, 5000 мАч, LiPo 1S, JST-PH 2.0 (план, не куплен; полярность не проверена)")},
        # Pico: a Schottky diode ORs the path with USB (datasheet). ESP32
        # boards: a removable link, opened before USB is plugged in.
        {"id": "d1", "type": "diode", "x": 700, "y": 520,
         "label": t("Schottky diode, at least 1 A (supply OR with USB)", "Диод Шоттки не менее 1 А (развязка с USB)"), "evidence": "unverified"}
        if board["or_diode"] else
        {"id": "d1", "type": "leverSplice2", "x": 700, "y": 520,
         "label": t("Removable link: open it before plugging USB in (mutually exclusive supplies)",
                    "Разъёмная перемычка: разомкните перед подключением USB (взаимоисключающие источники)")},
    ]
    a, k = ("d1:A", "d1:K") if board["or_diode"] else ("d1:1", "d1:2")
    part = t("the diode anode", "анод диода") if board["or_diode"] else t("the link", "перемычку")
    leave = t("Diode cathode", "Катод диода") if board["or_diode"] else t("Link", "Перемычка")
    w = [wire("w-gnd", board["gnd"], "", COLOURS["gnd"], "GND", "GND")]
    if m == "dfr0528":
        devices.append({"id": "ups", "type": "dfr0528", "x": 560, "y": 80,
                        "label": t("DFR0528 UPS HAT, wired by its header, not plugged onto the board",
                                   "DFR0528 UPS HAT, проводами к разъёму, не надет на плату")})
        w = [
            wire("w-gnd", board["gnd"], "ups:P6", COLOURS["gnd"], "GND · header pin 6 (inferred)", "GND · вывод 6 (предположительно)"),
            wire("w-sda", board["sda"], "ups:SDA", COLOURS["sda"], "SDA · header pin 3", "SDA · вывод 3"),
            wire("w-scl", board["scl"], "ups:SCL", COLOURS["scl"], "SCL · header pin 5", "SCL · вывод 5"),
            wire("w-5v", "ups:P2", a, COLOURS["pwr"], f"5 V out · header pin 2 (inferred) to {part['en']}", f"5 В выход · вывод 2 (предположительно) на {part['ru']}"),
            wire("w-sys", k, board["supply"], COLOURS["pwr"], f"{leave['en']} to {board['supply_name']}", f"{leave['ru']} на {board['supply_name']}"),
            wire("w-bat", "cell:+", "ups:BAT+", COLOURS["bat"], "Cell + to BAT+ (measure first)", "+ ячейки на BAT+ (сначала измерить)"),
            wire("w-batn", "cell:-", "ups:BAT-", COLOURS["batn"], "Cell - to BAT-", "- ячейки на BAT-"),
        ]
        return devices, w
    mod = MODULES[m]
    # A pinHeader's "a" and "b" are the two ends of one contact, so the bus
    # side and the battery side are two stand-ins, "a" ends only.
    bus, bat = mod["pins"][:4], mod["pins"][4:]
    devices.append({"id": "gauge", "type": "pinHeader", "ways": 4, "x": 560, "y": 80, "evidence": "unverified",
                    "label": t(f"{mod['name']} · bus side: " + ", ".join(bus) + " (no Bench Wiring type; contacts 1a-4a in this order)",
                               f"{mod['name']} · сторона шины: " + ", ".join(bus) + " (типа в Bench Wiring нет; контакты 1a-4a в этом порядке)")})
    devices.append({"id": "gbat", "type": "pinHeader", "ways": 4, "x": 560, "y": 360, "evidence": "unverified",
                    "label": t(f"{mod['name']} · battery side: " + ", ".join(bat) + " (contacts 1a-" + str(len(bat)) + "a in this order)",
                               f"{mod['name']} · сторона батареи: " + ", ".join(bat) + " (контакты 1a-" + str(len(bat)) + "a в этом порядке)")})
    w = [
        wire("w-3v3", board["3v3"], "gauge:1a", COLOURS["3v3"], f"3V3 to {bus[0]}", f"3V3 на {bus[0]}"),
        wire("w-gnd", board["gnd"], "gauge:2a", COLOURS["gnd"], "GND", "GND"),
        wire("w-scl", board["scl"], "gauge:3a", COLOURS["scl"], "SCL", "SCL"),
        wire("w-sda", board["sda"], "gauge:4a", COLOURS["sda"], "SDA", "SDA"),
        wire("w-bat", "cell:+", "gbat:1a", COLOURS["bat"], f"Cell + to {bat[0]} (measure first)", f"+ ячейки на {bat[0]} (сначала измерить)"),
        wire("w-batn", "cell:-", "gbat:2a", COLOURS["batn"], f"Cell - to {bat[1]}", f"- ячейки на {bat[1]}"),
    ]
    if m == "babysitter":
        w += [
            wire("w-out", "gbat:3a", a, COLOURS["pwr"], f"OUT (power path) to {part['en']}", f"OUT (power path) на {part['ru']}"),
            wire("w-sys", k, board["supply"], COLOURS["pwr"], f"{leave['en']} to {board['supply_name']}", f"{leave['ru']} на {board['supply_name']}"),
            wire("w-gnd2", "gbat:4a", board["gnd2"], COLOURS["gnd"], "GND of OUT to the board's GND", "GND выхода OUT на GND платы"),
        ]
    elif board["own_charger"]:
        # DFR0563 on a FireBeetle: the cell sits on the board's own charger;
        # the gauge only senses it.
        devices = [d for d in devices if d["id"] != "d1"]
        w += [wire("w-bat-board", "cell:+", "fb:P4.1", COLOURS["bat"], "Cell + also to the FireBeetle BAT+ (its own charger)", "+ ячейки также на BAT+ FireBeetle (её зарядник)"),
              wire("w-batn-board", "cell:-", "fb:P4.2", COLOURS["batn"], "Cell - to the FireBeetle BAT-", "- ячейки на BAT- FireBeetle")]
    elif not board["or_diode"]:
        # A 5 V input: one cell (3.0-4.2 V) needs a converter to 5 V, here the
        # catalog's TPS63070 buck-boost set to 5 V.
        devices.append({"id": "boost", "type": "tps63070", "x": 840, "y": 300,
                        "label": t("TPS63070 buck-boost, set to 5 V (measure VOUT before connecting the board)",
                                   "Повышающе-понижающий TPS63070, 5 В (измерьте VOUT до подключения платы)")})
        w += [
            wire("w-cell-d", "cell:+", a, COLOURS["pwr"], f"Cell + to {part['en']}", f"+ ячейки на {part['ru']}"),
            wire("w-boost-in", k, "boost:IN", COLOURS["pwr"], "Link to the converter's VIN", "Перемычка на VIN преобразователя"),
            wire("w-boost-gnd", "cell:-", "boost:GND", COLOURS["batn"], "Cell - to the converter's GND", "- ячейки на GND преобразователя"),
            wire("w-sys", "boost:OUT", board["supply"], COLOURS["pwr"], f"5 V out to {board['supply_name']}", f"Выход 5 В на {board['supply_name']}"),
            wire("w-gnd2", "boost:GND2", board["gnd2"], COLOURS["gnd"], "Converter GND to the board's GND", "GND преобразователя на GND платы"),
        ]
    else:
        w += [
            wire("w-cell-d", "cell:+", a, COLOURS["pwr"], f"Cell + to {part['en']} (the board runs from the cell)", f"+ ячейки на {part['ru']} (плата питается от ячейки)"),
            wire("w-sys", k, board["supply"], COLOURS["pwr"], f"{leave['en']} to {board['supply_name']}", f"{leave['ru']} на {board['supply_name']}"),
        ]
    return devices, w


def steps(m, b):
    board = BOARDS[b]
    mod_name = MODULES[m]["name"]
    s = [
        step(t("Remove power", "Снимите питание"), "off",
             t("Unplug USB, every supply and the cell. No pump is part of this setup.",
               "Отключите USB, все источники и ячейку. Насоса в этой сборке нет."),
             t("No LED lit; 0 V on 3V3.", "Светодиоды не горят; на 3V3 0 В."),
             t("Any voltage: find the remaining supply first.", "Есть напряжение: сначала найдите оставшийся источник.")),
        step(t("Check the cell", "Проверьте ячейку"), "off",
             t("Read the cell's label: 1S LiPo, 3.7 V, 4.2 V maximum, 5000 mAh, protection. Measure the plug: which pin is +. Compare with the + and - printed next to the module's battery socket. JST PH packs come in both wire orders.",
               "Прочитайте маркировку: LiPo 1S, 3,7 В, максимум 4,2 В, 5000 мАч, защита. Измерьте штекер: какой контакт +. Сравните с + и - у гнезда батареи модуля. Аккумуляторы с JST PH бывают с обоими порядками проводов."),
             t("3.0-4.2 V; + of the plug meets + of the socket.", "3,0-4,2 В; + штекера совпадает с + гнезда."),
             t("Reversed, below 3.0 V, above 4.25 V or swollen: do not connect it.", "Перепутано, ниже 3,0 В, выше 4,25 В или вздута: не подключайте.")),
    ]
    if m == "babysitter":
        s.append(step(t("Set the Babysitter", "Настройте Babysitter"), "off",
                      t("S2: 500 mA for the first charge (100 mA, 500 mA, 1.5 A or standby; the cell allows 2 A). Wire V_PU to the board's 3.3 V, never 5 V: it sets the I2C pull-up level. SYSOFF switch on.",
                        "S2: 500 мА для первого заряда (100 мА, 500 мА, 1,5 А или ожидание; ячейка допускает 2 А). V_PU к 3,3 В платы, никогда к 5 В: он задаёт уровень подтяжек I2C. Переключатель SYSOFF включён."),
                      t("Charge current noted for the Hub plan.", "Ток заряда записан для плана в Хабе."),
                      t("S2 position unclear: measure the charge current before leaving it.", "Положение S2 неясно: измерьте ток заряда, прежде чем оставлять.")))
    if m == "dfr0528":
        s.append(step(t("Check the HAT's bus level alone", "Проверьте уровень шины HAT отдельно"), "on",
                      t("A HAT for the Raspberry Pi Zero: do not plug it onto this board. Cell in, nothing else connected: press its key, then measure SDA (pin 3) and SCL (pin 5) to GND (pin 6) and 5 V on pin 2.",
                        "Это HAT для Raspberry Pi Zero: не надевайте его на плату. Ячейка вставлена, больше ничего не подключено: нажмите кнопку, измерьте SDA (вывод 3) и SCL (вывод 5) относительно GND (вывод 6) и 5 В на выводе 2."),
                      t("SDA and SCL 0 V or at most 3.4 V; pin 2 about 5 V.", "SDA и SCL 0 В или не выше 3,4 В; на выводе 2 около 5 В."),
                      t("SDA or SCL above 3.4 V: the HAT pulls up to 5 V, which would damage the board's pins; a level shifter is needed.",
                        "SDA или SCL выше 3,4 В: HAT подтягивает к 5 В, это повредит выводы платы; нужен преобразователь уровня.")))
    s += [
        step(t("Wire the I2C bus", "Подключите шину I2C"), "off",
             t(f"GND first, then SDA and SCL: {board['i2c']['en']}. " + ("Leave the HAT's 3V3 pins 1 and 17 free: they pass a Pi's 3.3 V through." if m == "dfr0528" else "3V3 to the module's supply."),
               f"Сначала GND, затем SDA и SCL: {board['i2c']['ru']}. " + ("Выводы 3V3 HAT (1 и 17) не подключайте: они передают 3,3 В от Pi." if m == "dfr0528" else "3V3 на питание модуля.")),
             t("Wires as drawn, one common ground.", "Провода как на схеме, одна общая земля."),
             t("A wire on 5 V at a GPIO: stop.", "Провод с 5 В на GPIO: остановитесь.")),
        step(t("Wire the supply path", "Подключите путь питания"), "off",
             t(board["supply_note"]["en"] + (" The diode's band (cathode) faces the board." if board["or_diode"] else " Leave the link open for now."),
               board["supply_note"]["ru"] + (" Полоска диода (катод) обращена к плате." if board["or_diode"] else " Пока оставьте перемычку разомкнутой.")),
             t("Path as drawn." + (" Diode band towards the board." if board["or_diode"] else " Link open."), "Путь как на схеме." + (" Полоска диода к плате." if board["or_diode"] else " Перемычка разомкнута.")),
             t("Unsure of the path: do not connect USB and the battery path at the same time.", "Путь неясен: не подключайте USB и батарейный путь одновременно.")),
    ]
    if board["or_diode"]:
        s.append(step(t("Back-feed check with USB", "Проверка обратного питания с USB"), "on",
             t(f"Cell in, USB connected. Measure the diode: {board['supply_name']} side above the other side means the diode blocks and USB does not feed the battery path. Then unplug USB: the Node keeps running from the cell.",
               f"Ячейка вставлена, USB подключён. Измерьте диод: если со стороны {board['supply_name']} напряжение выше, диод заперт, и USB не питает батарейный путь. Затем отключите USB: Узел продолжает работать от ячейки."),
             t("Diode reverse biased with USB; no reset when USB is unplugged.", "С USB диод заперт; при отключении USB нет перезапуска."),
             t("Current flows back, the board resets or anything gets warm: power off.", "Течёт обратный ток, плата перезапускается или что-то греется: снимите питание.")))
    elif m == "dfr0563" and board["own_charger"]:
        s.append(step(t("USB with the cell on the board", "USB с ячейкой на плате"), "on",
             t("The cell sits on the FireBeetle's own BAT socket: USB connected charges it through the board's charger, the designed use. Watch the charge LED and measure the cell: it must stop at 4.2 V.",
               "Ячейка стоит в гнезде BAT самой FireBeetle: при подключённом USB её заряжает зарядник платы, это штатный режим. Следите за светодиодом заряда и измерьте ячейку: заряд должен остановиться на 4,2 В."),
             t("Charge LED on while charging; the cell never above 4.2 V.", "Светодиод заряда горит при заряде; ячейка не выше 4,2 В."),
             t("Above 4.25 V or warm: unplug USB and the cell.", "Выше 4,25 В или греется: отключите USB и ячейку.")))
    else:
        s.append(step(t("One supply at a time", "Один источник одновременно"), "on",
             t("With USB unplugged, close the link: the Node starts from the battery path. To flash or read the console: open the link first, then plug USB in; unplug USB before closing the link again. Never both at once.",
               "С отключённым USB замкните перемычку: Узел стартует от батарейного пути. Для прошивки или консоли сначала разомкните перемычку, затем подключите USB; перед повторным замыканием отключите USB. Никогда одновременно."),
             t("The Node runs from the path alone; USB and the link are never connected together.", "Узел работает только от этого пути; USB и перемычка никогда не подключены вместе."),
             t("USB plugged in with the link closed: unplug USB first.", "USB подключён при замкнутой перемычке: сначала отключите USB.")))
    s += [
        step(t("Add the gauge in the Hub", "Добавьте измеритель в Хабе"), "on",
             t(f"Run the hardware status check, then power the Node. Devices, the Node, Components: add {mod_name}" + (", battery LaskaKit 6060100, charge current as set" if m == "babysitter" else ", battery LaskaKit 6060100") + ", apply. Energy page of the Node: source Battery, battery LaskaKit 6060100, fuel gauge gauge-0, save.",
               f"Выполните проверку состояния оборудования, затем включите Узел. Устройства, Узел, Компоненты: добавьте {mod_name}" + (", аккумулятор LaskaKit 6060100, ток заряда как установлен" if m == "babysitter" else ", аккумулятор LaskaKit 6060100") + ", примените. Страница энергии Узла: источник Аккумулятор, аккумулятор LaskaKit 6060100, измеритель gauge-0, сохраните."),
             t("Voltage and charge appear" + ("; current, power, capacities, temperature and health too" if m == "babysitter" else "; current, power and capacity are shown as not measured by this gauge") + ". The voltage is within 0.05 V of the meter.",
               "Появляются напряжение и заряд" + ("; также ток, мощность, ёмкости, температура и состояние" if m == "babysitter" else "; ток, мощность и ёмкость показаны как не измеряемые этим измерителем") + ". Напряжение отличается от мультиметра не более чем на 0,05 В."),
             t("No reading or a fault: power off, check wiring and address.", "Нет показаний или ошибка: снимите питание, проверьте проводку и адрес.")),
    ]
    if m == "babysitter":
        s.append(step(t("Configuration and its recovery", "Конфигурация и её восстановление"), "on",
                      t("The gauge state shows battery parameters written. Unplug the cell for 10 s and plug it back: the gauge returns to its ROM defaults and the Node writes the parameters again.",
                        "Состояние измерителя: параметры аккумулятора записаны. Отключите ячейку на 10 с и подключите снова: измеритель вернётся к значениям ПЗУ, и Узел снова запишет параметры."),
                      t("Journal: battery gauge lost its settings; restored. Full-charge capacity near 5000 mAh after learning.",
                        "Журнал: измеритель потерял настройки; восстановлены. Ёмкость при полном заряде около 5000 мАч после обучения."),
                      t("Sealed, variant or update failure shown: stop and record what the Node reported.",
                        "Показано запечатывание, другой вариант или сбой обновления: остановитесь и запишите, что сообщил Узел.")))
    if m == "dfr0528":
        s.append(step(t("Version and cut-off", "Версия и отключение"), "on",
                      t("The energy page names the HAT's firmware version and its cut-off (V1.1: output off below 5 %, restart by its key at 7 %; V1.2: restarts by itself at 7 % with a charger). Do not run it down to the cut-off unattended.",
                        "Страница энергии показывает версию прошивки HAT и его отключение (V1.1: выход выключается ниже 5 %, перезапуск кнопкой при 7 %; V1.2: сам при 7 % с зарядкой). Не разряжайте до отключения без присмотра."),
                      t("Version recorded; the Hub's critical level is at least 5 points above the cut-off.", "Версия записана; критический уровень Хаба минимум на 5 пунктов выше отключения."),
                      t("Version unknown: the Hub assumes the 10 % cut-off of V1.0; record what the HAT does.", "Версия неизвестна: Хаб берёт отключение 10 % как у V1.0; запишите, что делает HAT.")))
    s.append(step(t("Finish", "Завершение"), "on",
                  t("A gauge is a monitoring input only and never a reason to water. Record on the bench what was really wired and measured; this walkthrough stays unverified until then.",
                    "Измеритель только наблюдает и никогда не является причиной для полива. Запишите на стенде, что реально подключено и измерено; до тех пор walkthrough остаётся непроверенным."),
                  t("Results recorded.", "Результаты записаны."),
                  t("Anything differs from the drawing: update the walkthrough first.", "Что-то отличается от схемы: сначала исправьте walkthrough.")))
    return s


def walkthrough(m, b):
    board = BOARDS[b]
    mod_name = MODULES[m]["name"]
    devices, wires = layout(m, b)
    warnings = [
        t("Monitoring only: no gauge reading reaches a watering decision. No pump in this setup.",
          "Только мониторинг: ни одно показание измерителя не влияет на полив. Насоса в этой сборке нет."),
        t("The cell is planned, not bought: every figure is the maker's. Check polarity, voltage and protection on the delivered cell.",
          "Ячейка запланирована, не куплена: все цифры от производителя. Проверьте полярность, напряжение и защиту на полученной ячейке."),
        t("Drivers tested on a register-level simulation only; nothing here is hardware verified.",
          "Драйверы проверены только на имитации регистров; ничего здесь не проверено на оборудовании."),
    ]
    if m == "dfr0528":
        warnings.append(t("0x10 is also the VEML7700's address: not both on one bus. Header pin numbers are inferred from the Raspberry Pi layout, not documented by DFRobot.",
                          "0x10 это и адрес VEML7700: не оба на одной шине. Номера выводов разъёма выведены из раскладки Raspberry Pi, DFRobot их не документирует."))
    if m == "dfr0563":
        warnings.append(t("The DFR0563 does not charge: charge the cell with a LiPo charger (on the FireBeetle, its own).",
                          "DFR0563 не заряжает: заряжайте ячейку зарядником LiPo (на FireBeetle её собственным)."))
    return {
        "version": 1,
        "kind": "walkthrough",
        "title": t(f"Power · {mod_name} on {board['name']} with a 1S LiPo",
                   f"Питание · {mod_name} на {board['name']} с LiPo 1S"),
        "verification": t("Proposed · not wired, not measured. The gauge modules and the cell are not in the inventory yet.",
                          "Предложено · не собрано и не измерено. Модулей и ячейки пока нет в инвентаре."),
        "description": t(f"{mod_name} on the I2C bus of a {board['name']}, the planned LaskaKit 6060100 cell, and a supply path that keeps USB and the battery apart. Pins from the board profile and the vendors' names; every connection unverified.",
                         f"{mod_name} на шине I2C платы {board['name']}, запланированная ячейка LaskaKit 6060100 и путь питания, разделяющий USB и батарею. Выводы по профилю платы и названиям производителей; все соединения не проверены."),
        "power": "off",
        "devices": devices,
        "wires": [w for w in wires if w["to"]],
        "steps": steps(m, b),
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
    for m in MODULES:
        for b in BOARDS:
            if (m, b) in UNSUPPORTED:
                continue
            slug = f"gauge-{MODULES[m]['slug']}-{b}"
            path = OUT / f"{slug}.json"
            body = walkthrough(m, b)
            old = json.loads(path.read_text(encoding="utf-8")) if path.exists() else None
            if old is not None and {k: v for k, v in old.items() if k != "updatedAt"} == body:
                continue
            stale.append(slug)
            if not check:
                body["updatedAt"] = now
                path.write_bytes((json.dumps(body, ensure_ascii=False, indent=2) + "\n").encode("utf-8"))
    if check and stale:
        print("out of date: " + ", ".join(stale))
        sys.exit(1)
    print("written: " + ", ".join(stale) if stale else "up to date")


if __name__ == "__main__":
    main()
