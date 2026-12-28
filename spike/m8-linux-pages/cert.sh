#!/bin/sh
# A made-up authority and one certificate for every name the trial uses. Goes to work/ (not committed).
set -e
cd /spike/work
openssl req -x509 -newkey rsa:2048 -nodes -days 30 -subj "/CN=Trial authority" -keyout ca.key -out ca.crt 2>/dev/null
openssl req -newkey rsa:2048 -nodes -subj "/CN=trial" -keyout site.key -out site.csr 2>/dev/null
printf 'subjectAltName=DNS:*.out.example,DNS:*.allowed.example,DNS:*.dup.allowed.example,DNS:api.allowed.example,DNS:allowed.example.evil.example,DNS:*.evil.example,DNS:localhost,DNS:*.localhost,DNS:*.local,DNS:printer.lan,IP:127.0.0.1,IP:10.77.0.2,IP:::1\nextendedKeyUsage=serverAuth\n' > ext
openssl x509 -req -in site.csr -CA ca.crt -CAkey ca.key -CAcreateserial -days 30 -extfile ext -out site.crt 2>/dev/null
cat site.key site.crt > site.pem
