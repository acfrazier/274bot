"""Exception types raised when receipt evidence cannot be trusted."""


class InvalidEvidence(ValueError):
    """The supplied receipt cannot establish a comparable measurement."""


class InvalidRefresh(InvalidEvidence):
    """Presentation and mode-query evidence cannot establish the refresh band."""