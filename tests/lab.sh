#!/bin/bash
# A small internet inside Linux network namespaces: one "PC" with two lines of 80 and 40 Mbit/s
# and a server behind them. Checks that programs that know nothing about Rawafed get both.
# Needs root, iproute2, iperf3, nginx, jq, curl, python3.   Usage: sudo tests/lab.sh path/to/Rawafed
set -u
BIN=$(realpath "$1"); T=$(mktemp -d); T_DIR=$T; A=80; B=40; FAILED=0
pc() { ip netns exec rpc "$@"; }
srv() { ip netns exec rsrv "$@"; }
cleanup() { for n in rpc rsrv; do ip netns pids $n 2>/dev/null | xargs -r kill -9; ip netns del $n 2>/dev/null; done; kill $(jobs -p) 2>/dev/null; rm -rf "$T"; }
trap cleanup EXIT
check() { if (( $(echo "$2" | jq -R "tonumber $3") == 1 )); then echo "ok    $1: $2"; else echo "FAIL  $1: $2"; FAILED=1; fi; }
say() { if [ "$2" = "$3" ]; then echo "ok    $1"; else echo "FAIL  $1: got '$2', want '$3'"; FAILED=1; fi; }
yes() { echo "if $1 then 1 else 0 end"; }

ip netns add rpc; ip netns add rsrv
for i in 1 2; do
  ip link add line$i netns rpc type veth peer name isp$i netns rsrv
  pc ip addr add 10.$i.0.2/24 dev line$i; pc ip link set line$i up
  srv ip addr add 10.$i.0.1/24 dev isp$i; srv ip link set isp$i up
  pc ip route add default via 10.$i.0.1 metric $((i * 100))
done
pc ip link set lo up; srv ip link set lo up
for a in 203.0.113.10 203.0.113.20 1.1.1.1 8.8.8.8; do srv ip addr add $a/32 dev lo; done
shape() { srv tc qdisc replace dev isp$1 root tbf rate ${2}mbit burst 64k latency 60ms; }
shape 1 $A; shape 2 $B

head -c 120000000 /dev/urandom > "$T/big.bin"; ln "$T/big.bin" "$T/plain.bin"; ln "$T/big.bin" "$T/few.bin"; SUM=$(sha256sum < "$T/big.bin")
cat > "$T/nginx.conf" <<N
daemon off; pid $T/n.pid; error_log $T/n.err; events { worker_connections 4096; }
http { access_log off; limit_conn_zone \$binary_remote_addr zone=a:1m; default_type application/octet-stream;
 server { listen 203.0.113.10:80; listen 203.0.113.20:80; root $T;
  location = /go { return 302 /big.bin; } location = /plain.bin { max_ranges 0; }
  location = /few.bin { limit_conn a 3; }
  location = /no.bin { if (\$remote_addr = 10.1.0.2) { return 429; } rewrite ^ /big.bin; }
  location = /me { default_type text/plain; return 200 \$remote_addr; } } }
N
chmod 755 "$T"; srv nginx -c "$T/nginx.conf" & 
for p in 5201 5202; do srv iperf3 -s -p $p >/dev/null & done
cat > "$T/dns.py" <<'P'
import socket,threading
# The routers know printer.lan, filter blocked.test and never answer for quiet.test. The public servers
# know every name but printer.lan.
def go(ip,router):
    s=socket.socket(socket.AF_INET,socket.SOCK_DGRAM); s.bind((ip,53))
    while 1:
        q,a=s.recvfrom(2000); ip=[203,0,113,10]
        if router and b'\x05quiet' in q: continue
        if router and b'\x07blocked' in q: ip=[203,0,113,99]
        if b'\x07printer' in q:
            if not router: s.sendto(q[:2]+b'\x81\x83'+q[4:6]+b'\0\0\0\0\0\0'+q[12:],a); continue
            ip=[203,0,113,20]
        s.sendto(q[:2]+b'\x81\x80'+q[4:6]+b'\0\1\0\0\0\0'+q[12:]+b'\xc0\x0c\0\1\0\1\0\0\0\x09\0\4'+bytes(ip),a)
e=socket.socket(socket.AF_INET,socket.SOCK_DGRAM); e.bind(('203.0.113.10',7000))
for a in (('1.1.1.1',0),('8.8.8.8',0),('10.1.0.1',1),('10.2.0.1',1)): threading.Thread(target=go,args=a,daemon=True).start()
while 1:
    q,a=e.recvfrom(9000); e.sendto(a[0].encode()+b' '+q,a)
P
srv python3 "$T/dns.py" &
sleep 1
mkdir -p /etc/netns/rpc; echo "nameserver 198.18.77.2" > /etc/netns/rpc/resolv.conf

export RAWAFED_DIR="$T/cfg" RAWAFED_PORT=7799 RAWAFED_TEST_DNS=1 RAWAFED_PROBE=203.0.113.10:80 RAWAFED_TEST_URL=http://203.0.113.10/no.bin,http://203.0.113.10/big.bin RAWAFED_TEST_EXE=${TEST_EXE:-steam.exe} HOME="$T/home"
mkdir -p "$HOME" "$RAWAFED_DIR"; pc "$BIN" > "$T/url" 2>"$T/err" & APP=$!
sleep 3; KEY=$(sed 's/.*#//' "$T/url")
api() { pc curl -s -m 20 -H "x-key: $KEY" -H 'content-type: application/json' ${2:+-d "$2"} "http://127.0.0.1:7799/api/$1"; }
iperf() { # The server refuses while it still clears up the last test.
  local n v; for n in 1 2 3; do v=$(pc iperf3 -c 203.0.113.10 -t ${T_S:-8} -O 2 -J "$@" | jq '.end.sum_received.bits_per_second // empty|./1e6*10|round/10'); [ -n "$v" ] && break; sleep 2; done; echo "${v:-0}"; }

api state >/dev/null; sleep 4 # lines are looked at only while someone is watching or merging
api lang '{"lang":"tr"}'
say "speaks the chosen language" "$(pc curl -s http://127.0.0.1:7799/ | grep -o "let lang='..'")$(pc curl -s http://127.0.0.1:7799/lang/tr.json | jq -r .settings)" "let lang='tr'Ayarlar"
api look '{"look":"rum"}'; say "wears the chosen design" "$(pc curl -s http://127.0.0.1:7799/ | grep -o "<html[^>]*" | grep -o "look=.*")" 'look="rum"'
say "fonts are there" "$(for f in head-arabic text-latin-ext nothing; do pc curl -s -o /dev/null -w "%{http_code} " http://127.0.0.1:7799/$f.woff2; done)" "200 200 404 "
say "page needs the key" "$(pc curl -s -o /dev/null -w '%{http_code}' http://127.0.0.1:7799/api/state)" 403
say "page refuses other names" "$(pc curl -s -o /dev/null -w '%{http_code}' -H 'Host: evil.test:7799' http://127.0.0.1:7799/)" 403
say "finds both lines" "$(api state | jq '[.lines[]|select(.ok)]|length')" 2
check "one line, 12 streams, Mbit/s (before)" "$(iperf -R -P 12)" "|$(yes '. < 82')"
say "starts" "$(api run '{"on":true}' | jq -r .error)" null
check "merged download, 12 streams, Mbit/s" "$(iperf -R -P 12)" "|$(yes '. > 98')"
shapeup() { pc tc qdisc replace dev line$1 root tbf rate ${2}mbit burst 64k latency 60ms; }; shapeup 1 $A; shapeup 2 $B
check "merged upload, 12 streams, Mbit/s" "$(iperf -P 12)" "|$(yes '. > 95')"
pc tc qdisc del dev line1 root; pc tc qdisc del dev line2 root
check "one stream stays on one line, Mbit/s" "$(iperf -R -P 1)" "|$(yes '. > 70 and . < 82')"
say "names resolve through the merge" "$(pc curl -s -m 5 http://some.site.test/me | grep -c '^10\.[12]\.0\.2$')" 1
name() { pc python3 -c "import socket;print(socket.gethostbyname('$1'))" 2>&1 | tail -1; }
say "a name only the router knows" "$(name printer.lan)" 203.0.113.20
say "the router's filter is respected" "$(name blocked.test)" 203.0.113.99
say "a router that doesn't answer is helped out" "$(name quiet.test)" 203.0.113.10
pc curl -s -m 60 -o "$T/got" http://203.0.113.10/big.bin; say "file through the merge is intact" "$(sha256sum < "$T/got")" "$SUM"
cat > "$T/udp.py" <<'P'
import socket
s=socket.socket(socket.AF_INET,socket.SOCK_DGRAM); s.settimeout(3); seen=set(); ok=0
for i in range(200):
    m=b'%d '%i+b'x'*1200; s.sendto(m,('203.0.113.10',7000)); r,_=s.recvfrom(9000); ip,b=r.split(b' ',1); seen.add(ip); ok+=b==m
print(ok,len(seen))
P
say "game-style UDP: all back, one line" "$(pc python3 "$T/udp.py")" "200 1"

# A program is moved while it is busy: what it has open must follow, not only what it opens next.
cat > "$T/move.py" <<'P'
import socket,time
s=socket.socket(socket.AF_INET,socket.SOCK_DGRAM); s.settimeout(1); last=''
for i in range(60):
    s.sendto(b'x',('203.0.113.10',7000))
    try: last=s.recvfrom(9000)[0].split(b' ')[0].decode()
    except OSError: pass
    time.sleep(.1)
print(last)
P
for n in 2 1; do
  pc curl -s -m 20 --limit-rate 500k -o /dev/null http://203.0.113.10/big.bin & OLD=$!
  pc python3 "$T/move.py" > "$T/moved" & U=$!
  sleep 2; api app "{\"exe\":\"$RAWAFED_TEST_EXE\",\"mode\":{\"kind\":\"single\",\"line\":\"line$n\"}}"
  sleep 1; say "only line$n: new connections" "$(for _ in 1 2 3 4; do pc curl -s -m 5 http://203.0.113.10/me; echo; done | sort -u)" "10.$n.0.2"
  sleep 1; say "  nothing is left on the other" "$(api state | jq -c "[.apps[]|select(.exe==\"$RAWAFED_TEST_EXE\")|.by|keys[]]-[\"line$n\"]")" "[]"
  wait $U; say "  an open UDP port moves too" "$(cat "$T/moved")" "10.$n.0.2"; kill $OLD 2>/dev/null; wait $OLD 2>/dev/null
done
api app "{\"exe\":\"$RAWAFED_TEST_EXE\",\"mode\":{\"kind\":\"auto\"}}"

# Line 2 swallows everything for one server without a word, though the line itself is fine.
if srv ip rule add from 203.0.113.20 to 10.2.0.0/24 blackhole 2>/dev/null; then
  W=$(seq 12 | xargs -P 12 -I{} ip netns exec rpc curl -s -o /dev/null -m 9 -w '%{time_total}\n' http://203.0.113.20/me)
  say "12 connections with one line hanging: none lost" "$(wc -l <<<"$W")" 12
  check "  slowest of them, seconds" "$(sort -n <<<"$W" | tail -1)" "|$(yes '. < 1.5')"
  srv ip rule del from 203.0.113.20 to 10.2.0.0/24 blackhole
fi

# Line 2 still answers but loses every packet with real data in it, like Wi-Fi at the edge of its range.
srv tc qdisc replace dev isp2 root tbf rate 10mbit burst 600 latency 50ms
N0=$SECONDS
# Slow downloads that stay open. Short ones can all end on line 1 before the next begins, and then line 2 is never asked.
while [ $((SECONDS-N0)) -lt 60 ] && [ "$(api state | jq '.lines[1].weak')" != true ]; do
  [ $(((SECONDS-N0)%15)) -gt 0 ] || for _ in $(seq 12); do pc curl -s -m 14 --limit-rate 30k -o /dev/null http://203.0.113.10/big.bin & done; sleep 1
done; pkill -f "limit-rate 30k" 2>/dev/null
say "a line that carries nothing is rested" "$(api state | jq -c '[.lines[].weak]')" "[false,true]"; echo "      after about $((SECONDS-N0)) s"
check "  a page then takes, seconds" "$(for _ in $(seq 6); do pc curl -s -m 9 -o /dev/null -w '%{time_total}\n' http://203.0.113.10/dns.py; done | sort -n | tail -1)" "|$(yes '. < 0.5')"
shape 2 $B; for _ in $(seq 90); do sleep 1; [ "$(api state | jq '.lines[1].weak')" = false ] && break; done
say "and used again once it recovers" "$(api state | jq -c '[.lines[].weak]')" "[false,false]"

for f in big.bin go plain.bin few.bin slow; do
  N0=; [ $f = slow ] && { shape 2 5; f=big.bin; N0=slow; }
  api download "{\"url\":\"http://203.0.113.10/$f\",\"streams\":0}" >/dev/null
  S=$(date +%s.%N)
  for _ in $(seq 240); do st=$(api state | jq -r '.downloads[0].state.kind'); [ "$st" = done ] || [ "$st" = failed ] && break; sleep .25; done
  E=$(echo "$(date +%s.%N) - $S" | bc); N=$(api state | jq -r '.downloads[0].name')
  say "link download $f intact as '$N'" "$(sha256sum < "$HOME/Downloads/$N")" "$SUM"
  # One line alone brings 77. From the click to the last byte, runs differ by about 15.
  [ $f = plain.bin ] || check "  its speed${N0:+ with a second line of only 5}, Mbit/s" "$(echo "scale=1; 960/$E" | bc)" "|$(yes ". > $([ -n "$N0" ] && echo 70 || echo 85)")"
done; shape 2 $B
[ -z "${SHOT:-}" ] || api state > "$SHOT"

mkdir "$T/other"; say "another download folder" "$(api folder "{\"path\":\"$T/other\"}")$(api download '{"url":"http://203.0.113.10/me","streams":0}')" '{"error":null}{"error":null}'
sleep 3; say "  is used" "$(ls "$T/other")" me
say "  one that can't be written to is refused" "$(api folder '{"path":"/proc"}' | jq -r .error)" "you can't save in this folder"
api folder '{"reset":true}' >/dev/null

# The meter must agree with the network card, and a line at its limit must be left alone.
rx() { pc cat /sys/class/net/line$1/statistics/{rx,tx}_bytes | paste -sd+ | bc; }
sleep 3; check "data counted against what passed, %" "$(echo "scale=1; 100*$(api state | jq '.lines[1].used')/$(rx 2)" | bc)" "|$(yes '. > 98 and . < 101')"
api line '{"id":"line2","cap":0.01}'; sleep 3
say "a line at its limit is not used" "$(api state | jq -c '[.lines[].full]')$(for _ in 1 2 3 4 5 6; do pc curl -s -m 5 http://203.0.113.10/me; echo; done | sort -u)" "[false,true]10.1.0.2"
api line '{"id":"line2","cap":0}'; sleep 1; say "and is used again without one" "$(api state | jq -c '[.lines[].full]')" "[false,false]"

( sleep 3; pc ip link set line2 down ) &
( sleep 3.2; for _ in 1 2 3; do sleep 1; pc curl -s -m 6 http://203.0.113.10/me; echo; done > "$T/after" ) & AFTER=$!
api download '{"url":"http://203.0.113.10/big.bin","streams":16}' >/dev/null
for _ in $(seq 240); do st=$(api state | jq -r '.downloads[0].state.kind'); [ "$st" = done ] || [ "$st" = failed ] && break; sleep .25; done
say "download survives a line dying" "$(sha256sum < "$HOME/Downloads/$(api state | jq -r '.downloads[0].name')")" "$SUM"
wait $AFTER
say "new connections move to the living line" "$(grep -c '^10.1.0.2$' "$T/after")" 3
pc ip link set line2 up; sleep 2; pc ip route replace default via 10.2.0.1 dev line2 metric 200; sleep 7
say "line comes back by itself" "$(api state | jq '[.lines[]|select(.ok)]|length')" 2
api test '{}'; sleep 14
V=$(api state | jq -c "[.tested.lines[].rate*8/1e6|round]")
say "speed test: a server refusing one line spoils nothing ($V)" "$(jq -c "map(. > 30)" <<<"$V")" "[true,true]"
echo "      learned Mbit/s: $(api state | jq -c '[.lines[]|(.learned*8/1e6|round)]')"
# A download is under way on one line when the second one comes: it has to get its share.
cat > "$T_DIR/load.py" <<'P'
import socket,threading,time
end=time.time()+40
def go():
    while time.time()<end:
        try:
            s=socket.create_connection(('203.0.113.10',80),5); s.settimeout(5)
            s.sendall(b'GET /big.bin HTTP/1.0\r\n\r\n')
            while time.time()<end and s.recv(65536): pass
            s.close()
        except OSError: time.sleep(.2)
t=[threading.Thread(target=go) for _ in range(8)]
[x.start() for x in t]; [x.join() for x in t]
P
pc ip link set line2 down; sleep 4; pc python3 "$T_DIR/load.py" & L=$!; sleep 6
pc ip link set line2 up; sleep 1; pc ip route replace default via 10.2.0.1 dev line2 metric 200; sleep 24
D=$(api state | jq -c '[.lines[].down*8/1e6|round]'); say "a network that joins shares a running download ($D)" "$(jq -c 'map(. > 25)' <<<"$D")" "[true,true]"
wait $L; sleep 3
srv tc qdisc replace dev isp2 root tbf rate 400kbit burst 5k latency 400ms; api test '{}'; sleep 14
say "a line at 0.4 beside 77 Mbit/s is rested" "$(api state | jq -c '[.lines[].weak]')" "[false,true]"
# With merging off and the window closed the program must cost nothing, on a weak line above all.
api run '{"on":false}' >/dev/null; sleep 20; I=$(( $(rx 1) + $(rx 2) )); sleep 70
check "idle, KB in 70 s on both lines" "$(( ($(rx 1) + $(rx 2) - I) / 1000 ))" "|$(yes '. < 3')"
api run '{"on":true}' >/dev/null; sleep 3
shape 2 $B; api test '{}'; sleep 14
T_S=6 check "merged again, Mbit/s" "$(iperf -R -P 12)" "|$(yes '. > 98')"
api run '{"on":false}' >/dev/null; sleep 1
say "stopping gives the network back" "$(pc ip route | grep -c Rawafed)$(pc curl -s -m 5 http://203.0.113.10/me)" 010.1.0.2
api download '{"url":"http://203.0.113.10/big.bin","streams":0}' >/dev/null; sleep 7
kill -9 $APP $(pgrep -f "^$BIN") 2>/dev/null; sleep 1; H=$(jq -c '[.[0].size, ([.[0].missing[]|.[1]-.[0]]|add)]' "$RAWAFED_DIR/Rawafed/downloads.json")
pc "$BIN" > "$T/url" 2>>"$T/err" & APP=$!
sleep 2; KEY=$(sed 's/.*#//' "$T/url")
for _ in $(seq 120); do st=$(api state | jq -r '.downloads[0].state.kind'); [ "$st" = done ] || [ "$st" = failed ] && break; sleep .25; done
echo "      [size, still missing] when the power went: $H"
say "a download goes on after the PC goes off" "$(sha256sum < "$HOME/Downloads/$(api state | jq -r '.downloads[0].name')")" "$SUM"
say "  the language is remembered" "$(pc curl -s http://127.0.0.1:7799/ | grep -o "let lang='..'")" "let lang='tr'"
say "  and its own traffic makes no line look weak" "$(api state | jq -c '[.lines[].weak]')" "[false,false]"
sleep 6; say "nothing is left to resume" "$(ls "$RAWAFED_DIR/Rawafed" | grep -c downloads)" 0
say "the log is there to copy" "$(api log | grep -c "Rawafed $(grep -m1 ^version "$(dirname "$0")/../Cargo.toml" | cut -d'"' -f2)$")" 2
api run '{"on":true}' >/dev/null; kill -9 $APP $(pgrep -f "^$BIN") 2>/dev/null; sleep 1
say "a crash gives the network back" "$(pc ip route | grep -c Rawafed)$(pc curl -s -m 5 http://203.0.113.10/me)" 010.1.0.2
[ $FAILED = 0 ] && echo "all good" || { cat "$T/err" "$RAWAFED_DIR"/Rawafed/log.txt | tail -30; exit 1; }
