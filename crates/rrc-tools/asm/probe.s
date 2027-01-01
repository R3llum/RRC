; Reads and writes the addresses that a script names, to compare chips from the outside.
; The script begins in bank $81. Every bank of it is $8000 to $FFFF. What is read goes to $7E2000.
; Before it are 15 letters, to find it in a save state, and a byte that is $A5 in the end.
;   1, address (3 bytes), count, bytes...   writes the bytes to the same address
;   2, address, count                       reads that often from the same address
;   3, address, count                       reads that many addresses
;   4, count                                waits for about 13 * count cycles
;   5, address, count, bytes...            writes the bytes to addresses in a row
;   6, screen mode, byte                   starts a Super FX by writing the byte to $301F, waits in
;                                          work RAM until it stops, and puts at $0300 how long it took
;   7, address, 0, byte                     writes the byte, and waits in work RAM for a millisecond
;   anything else                           ends
.p816
.smart
script = $10
target = $14
output = $18
count  = $1c
run    = $0200
touch  = run + touch_start - run_start
time   = $0300

.segment "CODE"
start:	sei
	clc
	xce
	rep #$10
	sep #$20
	ldx #$1eff
	txs
	phk
	plb
	stz $4200
	lda #$80
	sta $2100
	ldx #$000f
:	lda marker,x
	sta $1ff0,x
	dex
	bpl :-
	ldx #run_end - run_start - 1
:	lda run_start,x
	sta run,x
	dex
	bpl :-
	ldx #$8000
	stx script
	lda #$81
	sta script + 2
	ldx #$2000
	stx output
	lda #$7e
	sta output + 2

next:	jsr byte
	dec
	beq write
	dec
	beq read
	dec
	beq walk
	dec
	beq pause
	dec
	beq store
	dec
	beq go
	dec
	beq poke
	lda #$a5
	sta $1fff
forever:	bra forever

write:	jsr arguments
:	jsr byte
	sta [target]
	dec count
	bne :-
	bra next

store:	jsr arguments
:	jsr byte
	sta [target]
	ldx target
	inx
	stx target
	dec count
	bne :-
	bra next

read:	jsr arguments
:	lda [target]
	jsr put
	dec count
	bne :-
	bra next

walk:	jsr arguments
:	lda [target]
	jsr put
	ldx target
	inx
	stx target
	dec count
	bne :-
	bra next

pause:	jsr byte
:	dec
	bne :-
	bra next

go:	jsr byte
	sta count
	jsr byte
	ldx #0
	jsr run
	stx time
	jmp next

poke:	jsr arguments
	jsr byte
	jsr touch
	jmp next

; The chip has the ROM while this runs, so it is copied to work RAM.
run_start:
	pha
	lda count
	sta $303a
	pla
	sta $301f
:	inx
	lda $3030
	and #$20
	bne :-
	stz $303a
	rts
touch_start:
	sta [target]
	ldx #$0200
:	dex
	bne :-
	rts
run_end:

arguments:
	jsr byte
	sta target
	jsr byte
	sta target + 1
	jsr byte
	sta target + 2
	jsr byte
	sta count
	rts

; The next byte of the script. The flags are those of A.
byte:	lda [script]
	ldx script
	inx
	bne :+
	inc script + 2
	ldx #$8000
:	stx script
	ora #0
	rts

put:	sta [output]
	ldx output
	inx
	stx output
	bne :+
	inc output + 2
:	rts

marker:	.byte "rrc-probe-here!", 0
