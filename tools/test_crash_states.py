"""Tests of tools/crash-states.py's own reading of a recording.

    python3 -m unittest discover -s tools -p 'test_crash_states.py'
"""
import importlib.util
import os
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
spec = importlib.util.spec_from_file_location("crash_states", os.path.join(HERE, "crash-states.py"))
cs = importlib.util.module_from_spec(spec)
spec.loader.exec_module(cs)


def write(at, data):
  return (at, data[:4096], len(data))


class PushBoundary(unittest.TestCase):
  def test_a_request_whose_headers_span_writes_is_found_whole(self):
    body = b"x" * 10
    net = [
      write(3, b"POST /r/main/push HTTP/1.1\r\nHost: h\r\n"),
      write(4, b"Content-Length: 10\r\n\r\n"),
      write(5, body[:4]),
      write(7, body[4:]),
    ]
    self.assertEqual(cs.push_complete_at(net), 7)

  def test_a_request_cut_short_is_not_taken_as_sent(self):
    net = [write(3, b"POST /r/main/push HTTP/1.1\r\nContent-Length: 10\r\n\r\nabc")]
    self.assertIsNone(cs.push_complete_at(net))

  def test_nothing_is_taken_as_pushed_where_no_whole_request_was_found(self):
    ws = "head " + "a" * 64 + "\npushed " + "b" * 64 + "\n"
    self.assertEqual(cs.push_facts(None, ws, "nv: now at 1234567"), (None, None, []))
    self.assertEqual(cs.push_facts(9, ws, "nv: now at 1234567"), (9, "b" * 64, ["1234567"]))


class Comparison(unittest.TestCase):
  def test_a_file_that_cannot_be_read_is_still_a_file_that_is_there(self):
    self.assertEqual(cs.differs({"a": b"1", "x": None}, {"a": b"1"}), ["x"])
    self.assertEqual(cs.differs({"a": b"1"}, {"a": b"1", "x": None}), ["x"])
    self.assertEqual(cs.differs({"a": None}, {"a": None}), [])


class Reproduction(unittest.TestCase):
  def test_a_binary_named_on_the_path_is_given_as_found_there(self):
    self.assertEqual(cs.nv_path("sh"), os.path.abspath(cs.shutil.which("sh")))
    self.assertEqual(cs.nv_path("./target/nv"), os.path.abspath("./target/nv"))


if __name__ == "__main__":
  unittest.main()
