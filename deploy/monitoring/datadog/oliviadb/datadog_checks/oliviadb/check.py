# SPDX-License-Identifier: BSD-3-Clause
from datadog_checks.base import OpenMetricsBaseCheckV2

from .metrics import METRIC_MAP


class OliviadbCheck(OpenMetricsBaseCheckV2):
    """Scrapes `/metrics` of an OliviaDB server; names are `oliviadb.<family>`."""

    __NAMESPACE__ = 'oliviadb'
    DEFAULT_METRIC_LIMIT = 0

    def get_default_config(self):
        return {'metrics': [METRIC_MAP], 'raw_metric_prefix': 'oliviadb_'}
