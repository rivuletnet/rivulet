"""Keeps the layout Finder wrote for the disk image, without what it says of this Mac.

  window.py <.DS_Store> <layout>     needs the ds-store package

Finder names the picture by an alias that holds the path of the mounted image file, and by
bookmarks (pBB*) that hold the IDs of this Mac's volumes. The alias alone, with nothing but the
picture's place on the image, is enough to show it.
"""
import sys

from ds_store import DSStore, store
from mac_alias import Alias

store.codecs.pop(b"pBBk")
with DSStore.open(sys.argv[1], "r") as found, DSStore.open(sys.argv[2], "w+") as kept:
    for entry in found:
        if entry.code.startswith(b"pBB"):
            continue
        if entry.code == b"icvp":
            alias = Alias.from_bytes(entry.value["backgroundImageAlias"])
            alias.volume.disk_image_alias = None
            entry.value["backgroundImageAlias"] = alias.to_bytes()
        kept.insert(entry)
