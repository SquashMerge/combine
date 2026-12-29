#!/bin/sh
# First program of combine-lx-host: a second machine for Combine, reached by ssh, with its own core,
# daemon and running app. It also answers for the made-up sites.
. /desk/services.sh
python3 /desk/site.py &
exec /usr/sbin/sshd -D -e -f /dev/null -p 2222 -h ~/.ssh/host_key -o UsePAM=no -o PidFile=none -o SetEnv="PATH=$PATH"
