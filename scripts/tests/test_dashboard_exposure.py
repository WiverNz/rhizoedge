#!/usr/bin/env python3
"""The dashboard proxy forwards exactly the reviewed routes (MOD-08).

`EXPOSED` holds, for every route the Hub serves, a sample path and the methods
the dashboard's Caddy forwards for it; empty means internal. A new Hub route
fails until it is added here with a decision, and a Caddy matcher that widens
or narrows what reaches the Hub fails until the table says so. The Hub checks
origin, size and permission again whatever Caddy lets through.
"""
import sys
import unittest

from script_test import load_script

d = load_script('ui/dashboard_exposure.py')

U = '0190a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b'
EXPOSED = {
    '/': ('/', ''),
    '/api/v1/activity': ('/api/v1/activity', 'GET'),
    '/api/v1/alerts': ('/api/v1/alerts', 'GET'),
    '/api/v1/alerts/{id}/ack': ('/api/v1/alerts/0190a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b/ack', 'POST'),
    '/api/v1/audit': ('/api/v1/audit', ''),
    '/api/v1/cameras': ('/api/v1/cameras', 'GET POST'),
    '/api/v1/cameras/{id}': ('/api/v1/cameras/x-1', 'DELETE GET PUT'),
    '/api/v1/cameras/{id}/capture': ('/api/v1/cameras/x-1/capture', 'POST'),
    '/api/v1/cameras/{id}/check': ('/api/v1/cameras/x-1/check', 'POST'),
    '/api/v1/commands/{id}': ('/api/v1/commands/0190a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b', 'GET'),
    '/api/v1/energy': ('/api/v1/energy', 'GET'),
    '/api/v1/energy/batteries': ('/api/v1/energy/batteries', 'GET'),
    '/api/v1/energy/estimate': ('/api/v1/energy/estimate', 'POST'),
    '/api/v1/energy/profiles': ('/api/v1/energy/profiles', 'GET'),
    '/api/v1/energy/tariff': ('/api/v1/energy/tariff', 'GET PUT'),
    '/api/v1/equipment': ('/api/v1/equipment', 'GET POST'),
    '/api/v1/equipment/categories': ('/api/v1/equipment/categories', 'GET'),
    '/api/v1/equipment/{id}': ('/api/v1/equipment/x-1', 'DELETE GET PUT'),
    '/api/v1/event-types': ('/api/v1/event-types', 'GET'),
    '/api/v1/firmware': ('/api/v1/firmware', 'GET POST'),
    '/api/v1/firmware/{id}': ('/api/v1/firmware/x-1', 'DELETE'),
    '/api/v1/grow-lights': ('/api/v1/grow-lights', 'GET'),
    '/api/v1/grow-lights/{id}': ('/api/v1/grow-lights/x-1', 'GET PUT'),
    '/api/v1/grow-lights/{id}/calibration': ('/api/v1/grow-lights/x-1/calibration', 'POST'),
    '/api/v1/grow-lights/{id}/stats': ('/api/v1/grow-lights/x-1/stats', 'GET'),
    '/api/v1/hardware/bench-cursor': ('/api/v1/hardware/bench-cursor', ''),
    '/api/v1/hardware/bench-history': ('/api/v1/hardware/bench-history', ''),
    '/api/v1/hardware/boards': ('/api/v1/hardware/boards', 'GET'),
    '/api/v1/hardware/boards/{id}': ('/api/v1/hardware/boards/x-1', 'GET'),
    '/api/v1/hardware/catalog': ('/api/v1/hardware/catalog', 'GET'),
    '/api/v1/hardware/catalog/{id}': ('/api/v1/hardware/catalog/x-1', 'GET'),
    '/api/v1/hardware/models': ('/api/v1/hardware/models', 'GET POST'),
    '/api/v1/hardware/models/{id}': ('/api/v1/hardware/models/x-1', 'DELETE GET PUT'),
    '/api/v1/hardware/nodes': ('/api/v1/hardware/nodes', 'GET'),
    '/api/v1/hardware/nodes/{id}': ('/api/v1/hardware/nodes/x-1', 'GET'),
    '/api/v1/hardware/nodes/{id}/layout': ('/api/v1/hardware/nodes/x-1/layout', 'GET PUT'),
    '/api/v1/hardware/nodes/{id}/wiring': ('/api/v1/hardware/nodes/x-1/wiring', ''),
    '/api/v1/hardware/nodes/{id}/wiring/checked': ('/api/v1/hardware/nodes/x-1/wiring/checked', ''),
    '/api/v1/hardware/parts': ('/api/v1/hardware/parts', ''),
    '/api/v1/hardware/parts/{type}': ('/api/v1/hardware/parts/x-1', ''),
    '/api/v1/hardware/pictures': ('/api/v1/hardware/pictures', 'GET'),
    '/api/v1/hardware/pictures/{type}': ('/api/v1/hardware/pictures/x-1', 'GET'),
    '/api/v1/hub': ('/api/v1/hub', 'GET PATCH'),
    '/api/v1/hub/status': ('/api/v1/hub/status', 'GET'),
    '/api/v1/intents/{id}': ('/api/v1/intents/0190a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b', ''),
    '/api/v1/journal': ('/api/v1/journal', 'GET'),
    '/api/v1/journal/catalog': ('/api/v1/journal/catalog', 'GET'),
    '/api/v1/journal/unprocessed': ('/api/v1/journal/unprocessed', 'GET'),
    '/api/v1/journal/unprocessed/{id}/{action}': ('/api/v1/journal/unprocessed/7/retry', 'POST'),
    '/api/v1/nodes': ('/api/v1/nodes', 'GET'),
    '/api/v1/nodes/expected': ('/api/v1/nodes/expected', 'GET POST'),
    '/api/v1/nodes/expected/{id}': ('/api/v1/nodes/expected/x-1', 'DELETE'),
    '/api/v1/nodes/{id}': ('/api/v1/nodes/x-1', 'PATCH'),
    '/api/v1/nodes/{id}/annotations': ('/api/v1/nodes/x-1/annotations', 'POST'),
    '/api/v1/nodes/{id}/annotations/{annotation_id}': ('/api/v1/nodes/x-1/annotations/0190a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b', 'DELETE PUT'),
    '/api/v1/nodes/{id}/commands': ('/api/v1/nodes/x-1/commands', 'GET'),
    '/api/v1/nodes/{id}/commands/calibrate': ('/api/v1/nodes/x-1/commands/calibrate', 'POST'),
    '/api/v1/nodes/{id}/commands/tare': ('/api/v1/nodes/x-1/commands/tare', 'POST'),
    '/api/v1/nodes/{id}/components/diagnostics': ('/api/v1/nodes/x-1/components/diagnostics', 'GET'),
    '/api/v1/nodes/{id}/components/plan': ('/api/v1/nodes/x-1/components/plan', 'GET PUT'),
    '/api/v1/nodes/{id}/components/plan/apply': ('/api/v1/nodes/x-1/components/plan/apply', 'POST'),
    '/api/v1/nodes/{id}/components/plan/discard': ('/api/v1/nodes/x-1/components/plan/discard', 'POST'),
    '/api/v1/nodes/{id}/components/plan/history': ('/api/v1/nodes/x-1/components/plan/history', 'GET'),
    '/api/v1/nodes/{id}/components/plan/restore': ('/api/v1/nodes/x-1/components/plan/restore', 'POST'),
    '/api/v1/nodes/{id}/components/plan/rollback': ('/api/v1/nodes/x-1/components/plan/rollback', 'POST'),
    '/api/v1/nodes/{id}/components/plan/suggest': ('/api/v1/nodes/x-1/components/plan/suggest', 'POST'),
    '/api/v1/nodes/{id}/components/plan/wiring': ('/api/v1/nodes/x-1/components/plan/wiring', 'GET'),
    '/api/v1/nodes/{id}/components/{component_id}': ('/api/v1/nodes/x-1/components/x-1', 'PATCH'),
    '/api/v1/nodes/{id}/components/{component_id}/calibration': ('/api/v1/nodes/x-1/components/x-1/calibration', 'GET'),
    '/api/v1/nodes/{id}/components/{component_id}/calibration/accept': ('/api/v1/nodes/x-1/components/x-1/calibration/accept', 'POST'),
    '/api/v1/nodes/{id}/components/{component_id}/calibration/runs': ('/api/v1/nodes/x-1/components/x-1/calibration/runs', 'DELETE POST'),
    '/api/v1/nodes/{id}/components/{component_id}/replaced': ('/api/v1/nodes/x-1/components/x-1/replaced', 'POST'),
    '/api/v1/nodes/{id}/components/{component_id}/service': ('/api/v1/nodes/x-1/components/x-1/service', 'DELETE PUT'),
    '/api/v1/nodes/{id}/config': ('/api/v1/nodes/x-1/config', 'PUT'),
    '/api/v1/nodes/{id}/diagnostics': ('/api/v1/nodes/x-1/diagnostics', 'GET POST'),
    '/api/v1/nodes/{id}/energy': ('/api/v1/nodes/x-1/energy', 'GET'),
    '/api/v1/nodes/{id}/energy/profile': ('/api/v1/nodes/x-1/energy/profile', 'PUT'),
    '/api/v1/nodes/{id}/energy/source': ('/api/v1/nodes/x-1/energy/source', 'PUT'),
    '/api/v1/nodes/{id}/environment': ('/api/v1/nodes/x-1/environment', 'GET'),
    '/api/v1/nodes/{id}/events': ('/api/v1/nodes/x-1/events', ''),
    '/api/v1/nodes/{id}/experimental': ('/api/v1/nodes/x-1/experimental', 'PUT'),
    '/api/v1/nodes/{id}/firmware': ('/api/v1/nodes/x-1/firmware', 'GET'),
    '/api/v1/nodes/{id}/firmware/cancel': ('/api/v1/nodes/x-1/firmware/cancel', 'POST'),
    '/api/v1/nodes/{id}/firmware/rollback': ('/api/v1/nodes/x-1/firmware/rollback', 'POST'),
    '/api/v1/nodes/{id}/firmware/update': ('/api/v1/nodes/x-1/firmware/update', 'POST'),
    '/api/v1/nodes/{id}/identify': ('/api/v1/nodes/x-1/identify', ''),
    '/api/v1/nodes/{id}/lights': ('/api/v1/nodes/x-1/lights', 'GET'),
    '/api/v1/nodes/{id}/lights/{actuator_id}': ('/api/v1/nodes/x-1/lights/x-1', 'PUT'),
    '/api/v1/nodes/{id}/log-level': ('/api/v1/nodes/x-1/log-level', 'POST'),
    '/api/v1/nodes/{id}/maintenance': ('/api/v1/nodes/x-1/maintenance', 'DELETE POST'),
    '/api/v1/nodes/{id}/measurements/export': ('/api/v1/nodes/x-1/measurements/export', 'GET'),
    '/api/v1/nodes/{id}/measurements/history': ('/api/v1/nodes/x-1/measurements/history', 'GET'),
    '/api/v1/nodes/{id}/measurements/latest': ('/api/v1/nodes/x-1/measurements/latest', 'GET'),
    '/api/v1/nodes/{id}/measurements/series': ('/api/v1/nodes/x-1/measurements/series', 'GET'),
    '/api/v1/nodes/{id}/power': ('/api/v1/nodes/x-1/power', 'PUT'),
    '/api/v1/nodes/{id}/pump/stop': ('/api/v1/nodes/x-1/pump/stop', 'POST'),
    '/api/v1/nodes/{id}/restart': ('/api/v1/nodes/x-1/restart', 'POST'),
    '/api/v1/nodes/{id}/scales/{component_id}': ('/api/v1/nodes/x-1/scales/x-1', 'GET PUT'),
    '/api/v1/nodes/{id}/scales/{component_id}/accept': ('/api/v1/nodes/x-1/scales/x-1/accept', 'POST'),
    '/api/v1/nodes/{id}/scales/{component_id}/calibration': ('/api/v1/nodes/x-1/scales/x-1/calibration', 'DELETE'),
    '/api/v1/nodes/{id}/scales/{component_id}/reference': ('/api/v1/nodes/x-1/scales/x-1/reference', 'POST'),
    '/api/v1/nodes/{id}/scales/{component_id}/tare': ('/api/v1/nodes/x-1/scales/x-1/tare', 'DELETE POST'),
    '/api/v1/nodes/{id}/scales/{component_id}/verify': ('/api/v1/nodes/x-1/scales/x-1/verify', 'POST'),
    '/api/v1/nodes/{id}/scales/{component_id}/zero': ('/api/v1/nodes/x-1/scales/x-1/zero', 'POST'),
    '/api/v1/nodes/{id}/scales/{component_id}/{analysis}': ('/api/v1/nodes/x-1/scales/x-1/reservoir', 'GET'),
    '/api/v1/nodes/{id}/setup': ('/api/v1/nodes/x-1/setup', 'GET PUT'),
    '/api/v1/nodes/{id}/telemetry-interval': ('/api/v1/nodes/x-1/telemetry-interval', 'PUT'),
    '/api/v1/nodes/{id}/timeline': ('/api/v1/nodes/x-1/timeline', 'GET'),
    '/api/v1/nodes/{id}/timeline/export': ('/api/v1/nodes/x-1/timeline/export', 'GET'),
    '/api/v1/notifications': ('/api/v1/notifications', 'GET'),
    '/api/v1/notifications/deliveries': ('/api/v1/notifications/deliveries', 'GET'),
    '/api/v1/notifications/preview': ('/api/v1/notifications/preview', 'GET'),
    '/api/v1/notifications/read': ('/api/v1/notifications/read', 'POST'),
    '/api/v1/notifications/settings': ('/api/v1/notifications/settings', 'GET POST'),
    '/api/v1/notifications/test': ('/api/v1/notifications/test', 'POST'),
    '/api/v1/overview': ('/api/v1/overview', ''),
    '/api/v1/photo-settings': ('/api/v1/photo-settings', 'GET PUT'),
    '/api/v1/photos': ('/api/v1/photos', 'GET POST'),
    '/api/v1/photos/{id}': ('/api/v1/photos/photo-0a1b', 'DELETE PATCH'),
    '/api/v1/photos/{id}/image': ('/api/v1/photos/photo-0a1b/image', 'PUT'),
    '/api/v1/photos/{id}/{variant}': ('/api/v1/photos/photo-0a1b/full', 'GET'),
    '/api/v1/plants': ('/api/v1/plants', 'GET POST'),
    '/api/v1/plants/{id}': ('/api/v1/plants/x-1', 'DELETE GET PATCH'),
    '/api/v1/plants/{id}/apply-preset': ('/api/v1/plants/x-1/apply-preset', 'POST'),
    '/api/v1/plants/{id}/auto-watering/disable': ('/api/v1/plants/x-1/auto-watering/disable', 'POST'),
    '/api/v1/plants/{id}/auto-watering/enable': ('/api/v1/plants/x-1/auto-watering/enable', 'POST'),
    '/api/v1/plants/{id}/bindings/actuator': ('/api/v1/plants/x-1/bindings/actuator', 'DELETE GET PUT'),
    '/api/v1/plants/{id}/bindings/sensors': ('/api/v1/plants/x-1/bindings/sensors', 'GET PUT'),
    '/api/v1/plants/{id}/bindings/sensors/{binding_id}': ('/api/v1/plants/x-1/bindings/sensors/x-1', 'DELETE'),
    '/api/v1/plants/{id}/details': ('/api/v1/plants/x-1/details', 'PATCH'),
    '/api/v1/plants/{id}/diary': ('/api/v1/plants/x-1/diary', 'GET'),
    '/api/v1/plants/{id}/events': ('/api/v1/plants/x-1/events', ''),
    '/api/v1/plants/{id}/lighting': ('/api/v1/plants/x-1/lighting', 'GET PUT'),
    '/api/v1/plants/{id}/lockout/clear': ('/api/v1/plants/x-1/lockout/clear', 'POST'),
    '/api/v1/plants/{id}/measurement-policies': ('/api/v1/plants/x-1/measurement-policies', ''),
    '/api/v1/plants/{id}/measurement-policies/{kind}': ('/api/v1/plants/x-1/measurement-policies/x-1', ''),
    '/api/v1/plants/{id}/measurements': ('/api/v1/plants/x-1/measurements', ''),
    '/api/v1/plants/{id}/moisture-reference': ('/api/v1/plants/x-1/moisture-reference', 'DELETE POST'),
    '/api/v1/plants/{id}/offline-policy': ('/api/v1/plants/x-1/offline-policy', ''),
    '/api/v1/plants/{id}/offline-policy/disable': ('/api/v1/plants/x-1/offline-policy/disable', ''),
    '/api/v1/plants/{id}/offline-policy/enable': ('/api/v1/plants/x-1/offline-policy/enable', ''),
    '/api/v1/plants/{id}/rain': ('/api/v1/plants/x-1/rain', 'GET PUT'),
    '/api/v1/plants/{id}/recommendation': ('/api/v1/plants/x-1/recommendation', ''),
    '/api/v1/plants/{id}/vision-report': ('/api/v1/plants/x-1/vision-report', 'GET POST'),
    '/api/v1/plants/{id}/water': ('/api/v1/plants/x-1/water', 'POST'),
    '/api/v1/plants/{id}/watering-events': ('/api/v1/plants/x-1/watering-events', ''),
    '/api/v1/presets': ('/api/v1/presets', 'GET'),
    '/api/v1/presets/{id}': ('/api/v1/presets/x-1', 'GET'),
    '/api/v1/profiles': ('/api/v1/profiles', ''),
    '/api/v1/profiles/{id}': ('/api/v1/profiles/x-1', ''),
    '/api/v1/quarantined-messages': ('/api/v1/quarantined-messages', ''),
    '/api/v1/rain/gauges': ('/api/v1/rain/gauges', 'GET'),
    '/api/v1/rain/gauges/{node}/{sensor}': ('/api/v1/rain/gauges/x-1/x-1', 'GET'),
    '/api/v1/scales': ('/api/v1/scales', 'GET'),
    '/api/v1/species': ('/api/v1/species', 'GET POST'),
    '/api/v1/species/{id}': ('/api/v1/species/x-1', 'DELETE GET PATCH'),
    '/api/v1/storage': ('/api/v1/storage', 'GET'),
    '/api/v1/sync/quarantined': ('/api/v1/sync/quarantined', ''),
    '/api/v1/sync/status': ('/api/v1/sync/status', 'GET'),
    '/health/live': ('/health/live', ''),
    '/health/ready': ('/health/ready', ''),
    '/ingest/v1/captures/{id}': ('/ingest/v1/captures/x-1', ''),
    '/ingest/v1/firmware/{release_id}/{part}': ('/ingest/v1/firmware/x-1/x-1', ''),
    '/ingest/v1/health': ('/ingest/v1/health', ''),
    '/metrics': ('/metrics', ''),
}

# Routes that must never reach the Hub through the dashboard, whatever the
# table says: metrics, health, audit, the Node-facing ingest listener, offline
# policies and raw quarantine data.
INTERNAL = (
    '/metrics', '/health/live', '/health/ready', '/api/v1/audit', '/ingest/v1/health',
    '/api/v1/plants/x-1/offline-policy', '/api/v1/plants/x-1/offline-policy/enable',
    '/api/v1/quarantined-messages', '/api/v1/sync/quarantined',
)


class Exposure(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.routes = d.hub_routes()
        cls.caddy = d.matchers()

    def test_every_hub_route_has_a_decision(self):
        missing = sorted(set(self.routes) - set(EXPOSED))
        gone = sorted(set(EXPOSED) - set(self.routes))
        self.assertEqual(missing, [], 'add these routes to EXPOSED with a decision')
        self.assertEqual(gone, [], 'these routes are no longer served')

    def test_caddy_forwards_exactly_the_reviewed_methods(self):
        for template, (sample, methods) in EXPOSED.items():
            want = set(methods.split())
            served = self.routes.get(template, set())
            self.assertLessEqual(want, served, template)
            got = {m for m in served if d.forwarded(m, sample, self.caddy)}
            self.assertEqual(got, want, template)

    def test_unknown_paths_and_methods_are_refused(self):
        self.assertFalse(d.forwarded('GET', '/api/v1/no-such-route', self.caddy))
        self.assertFalse(d.forwarded('DELETE', '/api/v1/nodes', self.caddy))

    def test_internal_routes_never_reach_the_hub(self):
        for path in INTERNAL:
            for m in d.METHODS_UPPER:
                self.assertFalse(d.forwarded(m, path, self.caddy), f'{m} {path}')

    def test_a_write_matcher_is_needed_for_a_write(self):
        caddy = d.matchers('''
@r {
    method GET
    path_regexp ^/api/v1/x$
}
import hub @r
''')
        self.assertTrue(d.forwarded('GET', '/api/v1/x', caddy))
        self.assertFalse(d.forwarded('POST', '/api/v1/x', caddy))


if __name__ == '__main__':
    sys.exit(unittest.main())
