# The shell owns the actual application and starts the monotonic clock before
# exec. Use a single observer: spawning Perl and sleep on every tick competes
# with AppKit's first window on cold, CPU-constrained macOS builders.
use strict;
use warnings;
use Time::HiRes qw(clock_gettime CLOCK_MONOTONIC usleep);
use JSON::PP qw(decode_json);

my ($start, $pid, $home, $binary, $db, $mode) = @ARGV;
die "invalid launch" unless $start =~ /^\d+$/ && $pid =~ /^[1-9]\d*$/;
sub elapsed { int(clock_gettime(CLOCK_MONOTONIC) * 1000 + 0.5) - $start }
my $endpoint = $db;
$endpoint =~ s{/conversations\.sqlite3$}{/native-control-v1} or die "invalid database path";
my ($database, $control, $jobs, $status, $verified, $attempts) = (-1,-1,-1,-1,-1,0);

# Never read or print the private control record. Only the shipped CLI can
# authenticate a UI response. Launch both independent probes in the same tick.
sub launch {
    my ($error, @args) = @_;
    my $child = open(my $pipe, '-|');
    die "cannot fork probe" unless defined $child;
    if (!$child) {
        open STDERR, '>', "$home/$error" or die "cannot open diagnostics";
        @ENV{qw(HOME CFFIXED_USER_HOME TMPDIR PATH)} = ($home, $home, $home, '/usr/bin:/bin');
        exec { $args[0] } @args or die "cannot run probe";
    }
    return $pipe;
}
for my $tick (0 .. 99) {
    usleep(50_000) if $tick;
    my $now = elapsed();
    last if $now >= 5000 || !kill(0, $pid);
    next unless -s $db;
    $database = $now if $database < 0;
    next unless -s $endpoint && -f _ && !-l $endpoint;
    $control = $now if $control < 0;
    ++$attempts;
    my $query = launch('sql.err', '/usr/bin/sqlite3', '-readonly', $db,
                       "SELECT count(*) FROM native_jobs WHERE state='running'");
    my $reply = launch('status.err', $binary, '--status');
    local $/;
    my $count = <$query>;
    my $settled = close($query) && defined($count) && $count =~ /\A0\n?\z/;
    $jobs = elapsed() if $settled;
    my $json = <$reply>;
    my $authenticated = close($reply);
    $status = elapsed() if $authenticated;
    next unless $settled && $authenticated;
    my $r = decode_json($json);
    die "invalid readiness status" unless
        ($r->{pid} // '') eq $pid && ($r->{method} // '') eq 'status' &&
        JSON::PP::is_bool($r->{accepted}) && $r->{accepted} &&
        !JSON::PP::is_bool($r->{status}{connected_extensions}) &&
        ($r->{status}{connected_extensions} // '') eq '0' && kill(0, $pid);
    $verified = elapsed();
    last;
}
print "$mode readiness (ms): database=$database control=$control jobs=$jobs status=$status verified=$verified attempts=$attempts\n";
exit(($verified >= 0 && $verified < 5000) ? 0 : 1);
