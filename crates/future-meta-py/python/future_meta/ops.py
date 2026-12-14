"""Offline validation, snapshot diagnostics, and verification checkpoints."""
from enum import Enum as _Enum
from . import _native


class CoverageDateStatus(str, _Enum):
    BEFORE_HISTORY = "BeforeHistory"
    COVERED = "Covered"
    BEYOND_CHECKED_THROUGH = "BeyondCheckedThrough"

    def __str__(self) -> str:
        return self.value


CoverageReport = _native.CoverageReport
UpdateState = _native.UpdateState
SnapshotDiagnostics = _native.SnapshotDiagnostics
ArchiveSummary = _native.ArchiveSummary
ContractCandidate = _native.ContractCandidate
validate_archive_bytes = _native.validate_archive_bytes
validate_archive_file = _native.validate_archive_file

__all__ = ['CoverageDateStatus', 'CoverageReport', 'UpdateState', 'SnapshotDiagnostics', 'ArchiveSummary', 'ContractCandidate', 'validate_archive_bytes', 'validate_archive_file']
