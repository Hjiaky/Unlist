# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 The Unlist contributors
"""The protocol: both generations, malformed messages, and nothing but messages on standard output."""

import io
import json

from django.test import SimpleTestCase

from unlist.mcp.server import LINE_MAX, SUPPORTED, Server, serve


class FakeTools:
    def describe(self):
        return [{"name": "echo", "inputSchema": {"type": "object"}}]

    def call(self, name, arguments):
        if arguments.get("fail"):
            raise RuntimeError("secret detail")
        return {"content": [{"type": "text", "text": json.dumps(arguments)}], "isError": False}


def modern(method, request_id=1, version="2026-07-28", **params):
    meta = {
        "io.modelcontextprotocol/protocolVersion": version,
        "io.modelcontextprotocol/clientCapabilities": {},
    }
    return {"jsonrpc": "2.0", "id": request_id, "method": method, "params": {**params, "_meta": meta}}


def old(method, request_id=1, **params):
    return {"jsonrpc": "2.0", "id": request_id, "method": method, "params": params}


class StatelessProtocolTests(SimpleTestCase):
    def setUp(self):
        self.server = Server(FakeTools())

    def ask(self, message):
        (answer,) = self.server.answer(message)
        return answer

    def test_discover(self):
        result = self.ask(modern("server/discover", "d1"))["result"]
        self.assertEqual(result["resultType"], "complete")
        self.assertEqual(result["supportedVersions"], list(SUPPORTED))
        self.assertEqual(result["capabilities"], {"tools": {}})
        self.assertEqual(result["_meta"]["io.modelcontextprotocol/serverInfo"]["name"], "unlist")
        self.assertEqual((result["cacheScope"], result["ttlMs"] > 0), ("public", True))

    def test_list_and_call_need_no_handshake(self):
        self.assertEqual(self.ask(modern("tools/list"))["result"]["tools"][0]["name"], "echo")
        result = self.ask(modern("tools/call", name="echo", arguments={"a": "ü"}))["result"]
        self.assertEqual((result["resultType"], json.loads(result["content"][0]["text"])), ("complete", {"a": "ü"}))

    def test_another_version_is_refused_with_the_supported_ones(self):
        error = self.ask(modern("tools/list", version="1900-01-01"))["error"]
        self.assertEqual(error["code"], -32022)
        self.assertEqual(error["data"], {"supported": list(SUPPORTED), "requested": "1900-01-01"})

    def test_a_request_without_version_or_capabilities_is_malformed(self):
        self.assertEqual(self.ask(old("tools/list"))["error"]["code"], -32602)
        incomplete = modern("tools/list")
        del incomplete["params"]["_meta"]["io.modelcontextprotocol/clientCapabilities"]
        self.assertEqual(self.ask(incomplete)["error"]["code"], -32602)

    def test_a_subscription_is_acknowledged_with_nothing_and_ends(self):
        first, last = self.server.answer(modern("subscriptions/listen", 7, notifications={"toolsListChanged": True}))
        self.assertEqual(first["method"], "notifications/subscriptions/acknowledged")
        self.assertEqual(first["params"]["notifications"], {})
        self.assertEqual((last["id"], last["result"]["resultType"]), (7, "complete"))

    def test_methods_that_do_not_exist(self):
        for method in ("ping", "initialize2", "resources/list"):
            self.assertEqual(self.ask(modern(method))["error"]["code"], -32601)
        self.assertEqual(self.ask(modern("tools/call", name="approve"))["error"]["code"], -32602)


class HandshakeProtocolTests(SimpleTestCase):
    def test_a_whole_conversation(self):
        server = Server(FakeTools())
        for asked, agreed in (("2025-06-18", "2025-06-18"), ("2025-11-25", "2025-11-25"), ("2024-11-05", "2025-11-25")):
            (answer,) = server.answer(old("initialize", protocolVersion=asked, capabilities={}))
            self.assertEqual(answer["result"]["protocolVersion"], agreed)
            self.assertEqual(answer["result"]["serverInfo"]["name"], "unlist")
        self.assertEqual(server.answer({"jsonrpc": "2.0", "method": "notifications/initialized"}), [])
        self.assertEqual(server.answer(old("ping", 2))[0]["result"], {})
        (answer,) = server.answer(old("tools/list", 3))
        self.assertEqual(set(answer["result"]), {"tools"})
        (answer,) = server.answer(old("tools/call", 4, name="echo", arguments={}))
        self.assertNotIn("resultType", answer["result"])


class LineTests(SimpleTestCase):
    def talk(self, *lines):
        out = io.BytesIO()
        serve(Server(FakeTools()), io.BytesIO(b"".join(lines)), out)
        return [json.loads(line) for line in out.getvalue().splitlines()]

    def test_malformed_input_is_answered_and_the_conversation_goes_on(self):
        good = json.dumps(modern("tools/list", 9)).encode() + b"\n"
        for bad, code in (
            (b"not json\n", -32700),
            (b"\xff\xfe\n", -32700),
            (b"[" * 100_000 + b"\n", -32700),
            (b"[]\n", -32600),
            (b'{"jsonrpc": "1.0", "id": 1, "method": "x"}\n', -32600),
            (b'{"jsonrpc": "2.0", "id": null, "method": "x"}\n', -32600),
            (b'{"jsonrpc": "2.0", "id": true, "method": "x"}\n', -32600),
            (b'{"jsonrpc": "2.0", "id": 1, "method": "x", "params": []}\n', -32602),
            (b'"' + b"x" * (LINE_MAX * 2) + b'"\n', -32600),
        ):
            with self.subTest(bad[:40]):
                first, second = self.talk(bad, b"\n", good)
                self.assertEqual(first["error"]["code"], code)
                self.assertEqual(second["id"], 9)

    def test_answers_and_notifications_get_no_answer(self):
        self.assertEqual(
            self.talk(
                b'{"jsonrpc": "2.0", "id": 1, "result": {}}\n',
                b'{"jsonrpc": "2.0", "method": "notifications/cancelled", "params": {"requestId": 1}}\n',
            ),
            [],
        )

    def test_a_failure_inside_does_not_tell_details(self):
        with self.assertLogs("unlist.mcp", "ERROR"):
            (answer,) = self.talk(
                json.dumps(modern("tools/call", name="echo", arguments={"fail": True})).encode() + b"\n"
            )
        self.assertEqual(answer["error"]["code"], -32603)
        self.assertNotIn("secret", json.dumps(answer))
