# SPDX-License-Identifier: BSD-3-Clause
import csv
from pathlib import Path
from unittest import mock

import pytest

from datadog_checks.base.constants import ServiceCheck
from datadog_checks.dev.utils import get_metadata_metrics
from datadog_checks.oliviadb import OliviadbCheck

HERE = Path(__file__).parent
INSTANCE = {'openmetrics_endpoint': 'http://localhost:8443/metrics'}


@pytest.fixture
def server_scrape():
    # `/metrics` of a running oliviadb-server with TLS, one server-run backup and a few requests.
    content = (HERE / 'fixtures' / 'metrics.txt').read_text()
    response = mock.MagicMock(
        status_code=200,
        iter_lines=lambda **kwargs: content.split('\n'),
        headers={'Content-Type': 'text/plain'},
    )
    with mock.patch('requests.Session.get', return_value=response):
        yield content


def test_server_metrics(dd_run_check, aggregator, server_scrape):
    dd_run_check(OliviadbCheck('oliviadb', {}, [INSTANCE]))

    aggregator.assert_service_check('oliviadb.openmetrics.health', ServiceCheck.OK)
    aggregator.assert_metric('oliviadb.storage_frozen', value=0)
    aggregator.assert_metric('oliviadb.http_requests.count')
    aggregator.assert_metric('oliviadb.native_request_duration_seconds.bucket')
    aggregator.assert_metric('oliviadb.tls_cert_expires_in_seconds')
    aggregator.assert_metrics_using_metadata(get_metadata_metrics())


def test_every_family_of_the_scrape_is_collected(dd_run_check, aggregator, server_scrape):
    dd_run_check(OliviadbCheck('oliviadb', {}, [INSTANCE]))
    declared = [line.split()[2:4] for line in server_scrape.splitlines() if line.startswith('# TYPE ')]
    sampled = {line.split('{')[0].split()[0] for line in server_scrape.splitlines() if line and line[0] != '#'}
    missing = []
    for name, kind in declared:
        series = [name, name + '_bucket'] if kind == 'histogram' else [name]
        if not sampled.intersection(series):
            continue  # declared, nothing to report yet
        short = name.removeprefix('oliviadb_')
        if kind == 'counter':
            short = short.removesuffix('_total') + '.count'
        elif kind == 'histogram':
            short += '.count'
        if not aggregator.metrics('oliviadb.' + short):
            missing.append(name)
    assert not missing


def test_metadata_has_no_duplicates():
    with open(HERE.parent / 'metadata.csv') as f:
        names = [row['metric_name'] for row in csv.DictReader(f)]
    assert len(names) == len(set(names))


def test_endpoint_down(dd_run_check, aggregator):
    check = OliviadbCheck('oliviadb', {}, [{'openmetrics_endpoint': 'http://127.0.0.1:1/metrics'}])
    with pytest.raises(Exception):
        dd_run_check(check)
    aggregator.assert_service_check('oliviadb.openmetrics.health', ServiceCheck.CRITICAL)
