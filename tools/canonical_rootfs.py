"""Normalize Docker tar metadata without extracting or changing file contents."""
import argparse
import gzip
import io
import tarfile


def normalize(source, destination):
    with tarfile.open(fileobj=source, mode="r:") as inp:
        members = inp.getmembers()
        # Ensure directory and file targets exist before link creation in RuntimeFiles.
        def rank(member):
            if member.isdir():
                return 0
            if member.islnk():
                return 2
            if member.issym():
                return 3
            return 1
        ordered = sorted(members, key=lambda m: (rank(m), m.name))
        emitted = set()
        with gzip.GzipFile(fileobj=destination, filename="", mode="wb", mtime=0, compresslevel=6) as gz:
            with tarfile.open(fileobj=gz, mode="w|", format=tarfile.PAX_FORMAT) as out:
                pending = ordered
                while pending:
                    deferred = []
                    for item in pending:
                        if item.islnk() and item.linkname.removeprefix("./") not in emitted:
                            deferred.append(item)
                            continue
                        item.mtime = 0
                        item.pax_headers = {k: v for k, v in item.pax_headers.items()
                                            if k not in ("mtime", "atime", "ctime", "LIBARCHIVE.creationtime")}
                        data = inp.extractfile(item) if item.isfile() else None
                        try:
                            out.addfile(item, data)
                        finally:
                            if data is not None:
                                data.close()
                        emitted.add(item.name.removeprefix("./"))
                    if len(deferred) == len(pending):
                        raise ValueError("unresolved rootfs hard links")
                    pending = deferred


def self_test():
    def sample(reverse):
        source = io.BytesIO()
        with tarfile.open(fileobj=source, mode="w") as out:
            for name in (["b", "a"] if reverse else ["a", "b"]):
                item = tarfile.TarInfo(name)
                item.mtime = 123 if reverse else 456
                item.size = 3
                out.addfile(item, io.BytesIO(b"abc"))
        source.seek(0)
        result = io.BytesIO()
        normalize(source, result)
        return result.getvalue()
    a, b = sample(False), sample(True)
    assert a == b
    with tarfile.open(fileobj=io.BytesIO(a), mode="r:gz") as archive:
        assert archive.getnames() == ["a", "b"]
        assert archive.extractfile("a").read() == b"abc"
    print("Deterministic rootfs test passed")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--self-test", action="store_true")
    parser.add_argument("source", nargs="?")
    parser.add_argument("destination", nargs="?")
    args = parser.parse_args()
    if args.self_test:
        self_test()
    else:
        with open(args.source, "rb") as source, open(args.destination, "wb") as destination:
            normalize(source, destination)
