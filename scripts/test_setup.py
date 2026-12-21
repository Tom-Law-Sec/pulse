"""Offline installer checks. No systemd, account, provider or VPN changes."""
import importlib.machinery
import os
from pathlib import Path
import tempfile
import types
import unittest
from unittest.mock import patch

loader = importlib.machinery.SourceFileLoader("pulse_server",str(Path(__file__).with_name("pulse-server")))
setup = types.ModuleType(loader.name)
loader.exec_module(setup)


class Setup(unittest.TestCase):
    def test_windows_checkout_installs_unix_shebang(self):
        with tempfile.TemporaryDirectory() as root:
            script = Path(root) / "pulse-server"
            script.write_bytes(b"#!/usr/bin/env python3\r\npass\r\n")
            self.assertEqual(setup.command_bytes(script), b"#!/usr/bin/env python3\npass\n")

    def test_address_scope(self):
        for addr in ["0.0.0.0","127.0.0.1","192.168.0.1","100.128.0.1","::","100.64.0.5\nExecStart=bad"]:
            with self.assertRaises(ValueError):
                setup.unit(addr, True)
        unit = setup.unit("100.64.0.5", False)
        for setting in ["UMask=0077","NoNewPrivileges=yes","--bind 100.64.0.5:8870"]:
            self.assertIn(setting,unit)
        for option in ["--execd","--monitor","--auto-approve","--cloud-dir","--wren-socket"]:
            self.assertNotIn(option,unit)
        self.assertIn("--cloud-dir",setup.unit("100.64.0.5", True))

    @unittest.skipUnless(os.name=="posix","Unix ownership and modes")
    def test_private_provider_config(self):
        with tempfile.TemporaryDirectory() as root:
            directory=Path(root)
            with patch.object(setup,"PROVIDERS",directory), patch.object(setup.sys.stdin,"isatty",return_value=True), patch.object(setup.getpass,"getpass",return_value="fixture"):
                setup.provider("claude","model-one")
                key=directory/"claude"
                self.assertEqual(key.stat().st_mode & 0o777,0o600)
                self.assertEqual(key.read_text(),"model-one\nfixture\n")
                with self.assertRaises(ValueError):
                    setup.provider("claude","untrusted\nsetting")
                link=directory/"gemini"
                link.symlink_to(key)
                with self.assertRaises(ValueError):
                    setup.provider("gemini","model-two")
                self.assertEqual(key.read_text(),"model-one\nfixture\n")

if __name__=="__main__":
    unittest.main()
