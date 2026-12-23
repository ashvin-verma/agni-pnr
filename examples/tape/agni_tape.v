// Weight tape: a read-only store that is read in address order
// (docs/dense_rom.md, section 12). A pointer in ordinary cells, LANES lanes
// of tape banks (module agni_tape_bank below: the macro, a black box for
// synthesis) and, with more than one bank per lane, the mux that picks the
// bank read.
//
//   rewind   sampled at the rising edge of clk: the next word read is word 0.
//            It wins over advance in the same clock (nothing is read).
//   advance  sampled at the rising edge of clk: read the next word. While it
//            is low nothing moves: the pointer and q hold.
//   q        LANES words of WIDTH bits, lane l in q[l*WIDTH +: WIDTH]. The
//            outputs are registered: q changes only after an edge, and then
//            holds.
//
// Latency: the word read by the edge that sampled advance can be registered
// from q at edge LATENCY after it, the same for every lane. LATENCY 2 (the
// default: the bank's output row) with advance high every clock:
//
//   edge      0        1        2        3        4
//   rewind    1        0        0        0        0
//   advance   x        1        1        1        1
//   q         .        .        .        w0       w1
//                                        ^ w0 is on q before edge 3 and is registered there
//
// LATENCY 1 (banks without the output row; they are less dense and set a
// longer clock, see the document): w0 is on q before edge 2.
//
// Reading past word DEPTH-1 is an error of the user: issue rewind first.
// The pointer starts at 0, so a rewind after power-up is not needed.
//
// Depth: a lane is ceil(DEPTH / BANK_DEPTH) banks of BANK_DEPTH words (the
// last one holds the rest). Only the bank that holds the word fires. A bank
// of 7 x 2^k words is full: 3584 = 7 planes of 512.
//
// Image: $readmemh, one line per word (step), LANES*WIDTH bits each, lane 0
// in the least significant WIDTH bits; exactly DEPTH lines.
module agni_tape #(
    parameter LANES = 16,
    parameter WIDTH = 32,
    parameter DEPTH = 3906,
    parameter LATENCY = 2,
    parameter IMAGE = "tape.hex",
    parameter BANK_DEPTH = 3584
) (
    input  wire                   clk,
    input  wire                   rewind,
    input  wire                   advance,
    output wire [LANES*WIDTH-1:0] q
);
  localparam W = LANES * WIDTH;
  localparam NB = (DEPTH + BANK_DEPTH - 1) / BANK_DEPTH;
  localparam AW = (BANK_DEPTH <= 2) ? 1 : $clog2(BANK_DEPTH);
  localparam BW = (NB <= 2) ? 1 : $clog2(NB);
  // the banks have one or two rows; more latency is registers after them
  localparam BL = (LATENCY <= 1) ? 1 : 2;
  // the macro is at least 17 words deep: a shorter last bank is declared 32
  // words deep (the words past the image read 0 and are never addressed)
  localparam MIN_BANK = 32;

  reg [AW-1:0] ptr = {AW{1'b0}};
  wire read = advance & ~rewind;
  wire [W-1:0] banks;

  genvar b, l;
  generate
    if (NB == 1) begin : g_one
      always @(posedge clk) begin
        if (rewind) ptr <= {AW{1'b0}};
        else if (advance) ptr <= ptr + 1'b1;
      end
      localparam D = (DEPTH < MIN_BANK && BANK_DEPTH >= MIN_BANK) ? MIN_BANK : DEPTH;
      localparam A = (D <= 2) ? 1 : $clog2(D);
      for (l = 0; l < LANES; l = l + 1) begin : g_lane
        agni_tape_bank #(
            .WIDTH(WIDTH), .DEPTH(D), .LATENCY(BL), .IMAGE(IMAGE),
            .OFFSET(0), .LSB(l * WIDTH), .LINE_BITS(W), .LINES(DEPTH)
        ) u (
            .clk(clk), .en(read), .addr(ptr[A-1:0]), .q(banks[l*WIDTH+:WIDTH])
        );
      end
    end else begin : g_many
      // the bank being read, and the bank whose word each row holds
      reg [BW-1:0] bank = {BW{1'b0}};
      reg [BW-1:0] sel1 = {BW{1'b0}};
      reg [BW-1:0] sel2 = {BW{1'b0}};
      always @(posedge clk) begin
        if (rewind) begin
          ptr  <= {AW{1'b0}};
          bank <= {BW{1'b0}};
        end else if (advance) begin
          if (ptr == BANK_DEPTH - 1) begin
            ptr  <= {AW{1'b0}};
            bank <= bank + 1'b1;
          end else ptr <= ptr + 1'b1;
        end
        if (read) sel1 <= bank;
        sel2 <= sel1;
      end
      wire [BW-1:0] sel = (BL == 1) ? sel1 : sel2;
      wire [W-1:0] qb[0:NB-1];
      wire [W-1:0] acc[0:NB];
      assign acc[0] = {W{1'b0}};
      for (b = 0; b < NB; b = b + 1) begin : g_bank
        localparam REST = (b == NB - 1) ? DEPTH - b * BANK_DEPTH : BANK_DEPTH;
        localparam D = (REST < MIN_BANK && BANK_DEPTH >= MIN_BANK) ? MIN_BANK : REST;
        localparam A = (D <= 2) ? 1 : $clog2(D);
        wire en = read & (bank == b);
        for (l = 0; l < LANES; l = l + 1) begin : g_lane
          agni_tape_bank #(
              .WIDTH(WIDTH), .DEPTH(D), .LATENCY(BL), .IMAGE(IMAGE),
              .OFFSET(b * BANK_DEPTH), .LSB(l * WIDTH), .LINE_BITS(W), .LINES(DEPTH)
          ) u (
              .clk(clk), .en(en), .addr(ptr[A-1:0]), .q(qb[b][l*WIDTH+:WIDTH])
          );
        end
        assign acc[b+1] = acc[b] | (qb[b] & {W{sel == b}});
      end
      assign banks = acc[NB];
    end
  endgenerate

  // LATENCY - 2 more clocks
  generate
    if (LATENCY <= 2) begin : g_direct
      assign q = banks;
    end else begin : g_pipe
      reg [W-1:0] pipe[0:LATENCY-3];
      integer k;
      initial for (k = 0; k < LATENCY - 2; k = k + 1) pipe[k] = {W{1'b0}};
      always @(posedge clk) begin
        pipe[0] <= banks;
        for (k = 1; k < LATENCY - 2; k = k + 1) pipe[k] <= pipe[k-1];
      end
      assign q = pipe[LATENCY-3];
    end
  endgenerate

`ifndef SYNTHESIS
  integer count = 0;
  always @(posedge clk) begin
    if (rewind) count <= 0;
    else if (advance) begin
      if (count >= DEPTH) $display("agni_tape %m: advance past word %0d (rewind first)", DEPTH - 1);
      else count <= count + 1;
    end
  end
`endif
endmodule

// Tape bank: the macro of the weight tape (docs/dense_rom.md, section 12;
// generator src/celllib/bank.rs). This file is the behavioural model of
// exactly that macro. Under synthesis (Yosys defines SYNTHESIS) the module
// is a black box: agni-pnr builds the macro from WIDTH, DEPTH, LATENCY and
// the image file, which it reads itself.
//
//   first row    word <= en ? image[addr] : word    at every rising edge of clk
//   output row   q    <= word                       at every rising edge (LATENCY 2)
//   LATENCY 1:   q = word
//
// Both rows power up at 0. An address at or past DEPTH reads 0, and so does
// a line past the image (a last bank declared deeper than what is left).
// DEPTH is 17 or more for the macro (the model takes any).
//
// Image: a $readmemh file of LINES lines of LINE_BITS bits. The bank holds
// bits [LSB +: WIDTH] of lines OFFSET .. OFFSET+DEPTH-1 (line OFFSET is
// address 0). A path that is not absolute is taken from the directory of
// the synthesized netlist (the simulator takes it from its working
// directory: run both in the directory of the design).
`ifdef SYNTHESIS
(* blackbox *)
module agni_tape_bank #(
    parameter WIDTH = 32,
    parameter DEPTH = 3584,
    parameter LATENCY = 2,
    parameter IMAGE = "tape.hex",
    parameter OFFSET = 0,
    parameter LSB = 0,
    parameter LINE_BITS = WIDTH,
    parameter LINES = OFFSET + DEPTH
) (
    input  wire                                           clk,
    input  wire                                           en,
    input  wire [((DEPTH <= 2) ? 1 : $clog2(DEPTH))-1:0] addr,
    output wire [WIDTH-1:0]                               q
);
endmodule
`else
module agni_tape_bank #(
    parameter WIDTH = 32,
    parameter DEPTH = 3584,
    parameter LATENCY = 2,
    parameter IMAGE = "tape.hex",
    parameter OFFSET = 0,
    parameter LSB = 0,
    parameter LINE_BITS = WIDTH,
    parameter LINES = OFFSET + DEPTH
) (
    input  wire                                           clk,
    input  wire                                           en,
    input  wire [((DEPTH <= 2) ? 1 : $clog2(DEPTH))-1:0] addr,
    output wire [WIDTH-1:0]                               q
);
  reg [LINE_BITS-1:0] mem[0:LINES-1];
  initial $readmemh(IMAGE, mem);

  reg [WIDTH-1:0] word = {WIDTH{1'b0}};
  reg [WIDTH-1:0] out = {WIDTH{1'b0}};
  wire [LINE_BITS-1:0] line = mem[OFFSET+addr];
  always @(posedge clk) begin
    if (en) word <= (addr < DEPTH && OFFSET + addr < LINES) ? line[LSB+:WIDTH] : {WIDTH{1'b0}};
    out <= word;
  end
  assign q = (LATENCY <= 1) ? word : out;
endmodule
`endif
